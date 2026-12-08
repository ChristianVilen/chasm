//! Runs a [`Client`] against a scripted chasmd on a real Unix socket and
//! prints what the client sees:
//!
//! 1. chasmd welcomes the client while recovering; an action waits for
//!    `DaemonReady`, then chasmd closes the connection without acking it.
//! 2. The client reconnects, resubscribes under fresh IDs and resends the
//!    action under the same ID; chasmd acks it.
//! 3. A `seq` gap and a page that doesn't continue the window each make the
//!    client resubscribe that topic.
//! 4. A `Reset { EpochChanged }` arrives in one write with the `Ack` of a
//!    second action: the client drops the connection, and with it the
//!    `Ack`, then resends the action to the new epoch's chasmd, which acks
//!    it.
//! 5. The new epoch's index holds an agent and two terminals; a delta
//!    changes one terminal and removes the other. The store ends equal to a
//!    fresh snapshot of the final rows.
//! 6. On a second connection, a Workspace snapshot of two worktree layouts,
//!    the selection and the UI state blob; deltas then split a window with
//!    a revision jump, move a terminal from one worktree to the other in
//!    one batch, and remove the selection. A delta that would show a
//!    terminal twice is rejected whole and the view stays as it was; after
//!    the resubscription the store ends equal to a fresh snapshot.
//!
//! `cargo run -p chasm-client --example scripted_peer`; exits non-zero if
//! the client misbehaves.

use std::io::BufReader;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc::RecvTimeoutError;
use std::thread;
use std::time::{Duration, Instant};

use chasm_client::{Applied, Client, Config, ConnState, Event, Store, TopicHandle, View};
use chasm_model::{Item, ItemBody, ItemId, ItemStatus, ScopeId, SessionId};
use chasm_protocol::{
    ActResult, Action, ActionId, ClientKind, ClientMsg, DaemonPhase, DaemonRow, ItemRev, Op,
    PROTOCOL, PageCursor, ProjectId, Rejection, ResetReason, Row, RunSeq, ServerMsg, SessionStatus,
    SessionSummary, SubId, TerminalId, TerminalKind, TerminalLifecycle, TerminalRow, TimelinePos,
    TimelineRow, Topic, TopicSnapshot, WorktreeRef, wire,
};

const TIMEOUT: Duration = Duration::from_secs(5);

fn main() {
    if let Err(e) = run(true) {
        eprintln!("scripted_peer: {e}");
        std::process::exit(1);
    }
    println!("ok");
}

type Result<T> = std::result::Result<T, String>;

fn session() -> SessionId {
    "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap()
}

fn row(epoch: u64, pos: u64, text: &str) -> TimelineRow {
    TimelineRow {
        pos: TimelinePos(pos),
        rev: ItemRev { epoch, n: 1 },
        item: Item {
            id: ItemId::message_block(RunSeq(1), "m", pos as u32),
            scope: ScopeId::Main {},
            parent: None,
            turn: None,
            status: ItemStatus::Streaming,
            at_ms: 0,
            body: ItemBody::AssistantText {
                text: text.into(),
                resume_at: None,
            },
        },
    }
}

fn cursor(epoch: u64, before: u64) -> PageCursor {
    PageCursor {
        epoch,
        before: TimelinePos(before),
    }
}

fn daemon(phase: DaemonPhase) -> Row {
    Row::Daemon(DaemonRow {
        phase,
        harnesses: Vec::new(),
        usage: Vec::new(),
        plugin_problem: None,
        profiles: Vec::new(),
    })
}

fn agent() -> Row {
    Row::Session(SessionSummary {
        harness: chasm_protocol::Harness::Claude,
        approvals: Default::default(),
        model: None,
        mode: None,
        effort: None,
        defaults: None,
        run_approvals: None,
        id: session(),
        cwd: "/w/feature".into(),
        project: Some(ProjectId("p".into())),
        profile: String::new(),
        title: Some("agent".into()),
        status: SessionStatus::Working {},
        effective_attention: None,
        disposition: None,
        stop: None,
        unseen: false,
        completed: false,
        draft_preview: None,
        queued: 0,
        background: None,
        open_request: None,
        created_ms: 1,
        last_activity_ms: 2,
    })
}

fn terminal(n: u128, kind: TerminalKind, lifecycle: TerminalLifecycle) -> TerminalRow {
    TerminalRow {
        id: TerminalId(ulid::Ulid(0x7000 + n)),
        worktree: WorktreeRef {
            project: ProjectId("p".into()),
            path: "/w/feature".into(),
        },
        kind,
        run: RunSeq(1),
        lifecycle,
        title: None,
        cwd: None,
        foreground: None,
        created_ms: 1,
        last_activity_ms: 1,
        bell_seq: 0,
        last_command: None,
        command: None,
    }
}

/// The popup shell as it starts, and after its shell printed, moved and
/// rang the bell.
fn popup(started: bool) -> Row {
    let mut t = terminal(1, TerminalKind::Popup, TerminalLifecycle::Starting {});
    if started {
        t.lifecycle = TerminalLifecycle::Running {};
        t.title = Some("make test".into());
        t.cwd = Some("/w/feature/src".into());
        t.foreground = Some("make".into());
        t.last_activity_ms = 5;
        t.bell_seq = 1;
    }
    Row::Terminal(t)
}

fn shell() -> Row {
    Row::Terminal(terminal(
        2,
        TerminalKind::Shell,
        TerminalLifecycle::Running {},
    ))
}

/// The index after step 5.
fn final_index() -> Vec<Row> {
    vec![daemon(DaemonPhase::ShuttingDown {}), agent(), popup(true)]
}

/// One side of a scripted connection.
struct Peer {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    epoch: u64,
}

impl Peer {
    fn accept(listener: &UnixListener, epoch: u64) -> Result<Self> {
        let (stream, _) = listener.accept().map_err(|e| e.to_string())?;
        stream
            .set_read_timeout(Some(TIMEOUT))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            writer: stream.try_clone().map_err(|e| e.to_string())?,
            reader: BufReader::new(stream),
            epoch,
        })
    }

    fn recv(&mut self) -> Result<ClientMsg> {
        wire::read(&mut self.reader)
            .map_err(|e| format!("peer read: {e}"))?
            .ok_or_else(|| "client closed the connection".to_owned())
    }

    fn send(&mut self, msg: ServerMsg) -> Result<()> {
        wire::write(&mut self.writer, &msg).map_err(|e| e.to_string())
    }

    /// Sends `msgs` in a single write, so the client reads them together.
    fn send_together(&mut self, msgs: &[ServerMsg]) -> Result<()> {
        let mut buf = Vec::new();
        for msg in msgs {
            wire::write(&mut buf, msg).map_err(|e| e.to_string())?;
        }
        std::io::Write::write_all(&mut self.writer, &buf).map_err(|e| e.to_string())
    }

    fn recv_act(&mut self) -> Result<(ActionId, Action)> {
        match self.recv()? {
            ClientMsg::Act { action_id, action } => Ok((action_id, action)),
            other => Err(format!("expected Act, got {other:?}")),
        }
    }

    fn ack(&mut self, action_id: ActionId) -> Result<()> {
        self.send(ServerMsg::Ack {
            action_id,
            result: ActResult::Done {
                created: None,
                draft_rev: None,
            },
        })
    }

    fn welcome(&mut self, phase: DaemonPhase) -> Result<()> {
        match self.recv()? {
            ClientMsg::Hello {
                protocol_min,
                protocol_max,
                ..
            } if (protocol_min..=protocol_max).contains(&PROTOCOL) => {}
            other => return Err(format!("expected Hello, got {other:?}")),
        }
        self.send(ServerMsg::Welcome {
            protocol: PROTOCOL,
            instance: "01ARZ3NDEKTSV4RRFFQ69G5FAW".parse().unwrap(),
            build_id: "scripted".into(),
            build_seq: 1,
            projection_epoch: self.epoch,
            phase,
        })
    }

    /// Expects `Subscribe`s for the Index and Timeline topics, in order.
    fn subscriptions(&mut self) -> Result<(SubId, SubId)> {
        let mut subs = Vec::new();
        for _ in 0..2 {
            match self.recv()? {
                ClientMsg::Subscribe { sub, .. } => subs.push(sub),
                other => return Err(format!("expected Subscribe, got {other:?}")),
            }
        }
        Ok((subs[0], subs[1]))
    }

    fn index_snapshot(&mut self, sub: SubId, rows: Vec<Row>) -> Result<()> {
        self.send(ServerMsg::Snapshot {
            sub,
            seq: 0,
            body: TopicSnapshot::Index { rows },
        })
    }

    fn timeline_snapshot(&mut self, sub: SubId, last: &str) -> Result<()> {
        let epoch = self.epoch;
        self.send(ServerMsg::Snapshot {
            sub,
            seq: 0,
            body: TopicSnapshot::Timeline {
                rows: vec![row(epoch, 10, "Hello"), row(epoch, 11, last)],
                len: 5,
                older: Some(cursor(epoch, 10)),
            },
        })
    }

    /// Expects an `Unsubscribe` of `old` and a new `Subscribe`.
    fn resubscribed(&mut self, old: SubId) -> Result<SubId> {
        match self.recv()? {
            ClientMsg::Unsubscribe { sub } if sub == old => {}
            other => return Err(format!("expected Unsubscribe {old:?}, got {other:?}")),
        }
        match self.recv()? {
            ClientMsg::Subscribe { sub, .. } if sub.0 > old.0 => Ok(sub),
            other => Err(format!("expected a fresh Subscribe, got {other:?}")),
        }
    }
}

/// chasmd's side of the script.
fn script(listener: &UnixListener) -> Result<()> {
    // 1: recovering; the action waits for DaemonReady and is never acked.
    let mut peer = Peer::accept(listener, 1)?;
    peer.welcome(DaemonPhase::Recovering { done: 0, total: 1 })?;
    let (index, timeline) = peer.subscriptions()?;
    peer.send(ServerMsg::Snapshot {
        sub: index,
        seq: 0,
        body: TopicSnapshot::Building { done: 0, total: 1 },
    })?;
    peer.send(ServerMsg::DaemonReady {})?;
    let (action_id, action) = peer.recv_act()?;
    drop(peer);

    // 2: the client resubscribes and resends the action unchanged.
    let mut peer = Peer::accept(listener, 1)?;
    peer.welcome(DaemonPhase::Ready {})?;
    let (index2, timeline2) = peer.subscriptions()?;
    if index2.0 <= timeline.0 || timeline2.0 <= index2.0 {
        return Err(format!(
            "subscription IDs reused: {index:?} {timeline:?} then {index2:?} {timeline2:?}"
        ));
    }
    if peer.recv_act()? != (action_id, action) {
        return Err("expected the action resent".into());
    }
    peer.index_snapshot(index2, vec![daemon(DaemonPhase::Ready {})])?;
    peer.timeline_snapshot(timeline2, "wor")?;
    peer.send(ServerMsg::Delta {
        sub: timeline2,
        seq: 1,
        ops: vec![Op::Append {
            id: row(1, 11, "").item.id,
            rev: ItemRev { epoch: 1, n: 2 },
            base_len: 3,
            text: "ld".into(),
        }],
    })?;
    peer.ack(action_id)?;

    // 3: a seq gap on the index.
    peer.send(ServerMsg::Delta {
        sub: index2,
        seq: 5,
        ops: vec![],
    })?;
    let index3 = peer.resubscribed(index2)?;
    peer.index_snapshot(index3, vec![daemon(DaemonPhase::Ready {})])?;
    // A page overlapping the shown rows.
    peer.send(ServerMsg::PageAdded {
        sub: timeline2,
        seq: 2,
        rows: vec![row(1, 11, "wor")],
        older: Some(cursor(1, 11)),
    })?;
    let timeline3 = peer.resubscribed(timeline2)?;
    peer.timeline_snapshot(timeline3, "world")?;

    // 4: the consumer acts on that snapshot; the epoch changes with the
    // action's ack right behind.
    let (second, action) = peer.recv_act()?;
    peer.send_together(&[
        ServerMsg::Reset {
            sub: index3,
            reason: ResetReason::EpochChanged {},
        },
        ServerMsg::Ack {
            action_id: second,
            result: ActResult::Rejected {
                reason: Rejection::Internal {
                    message: "sent on an abandoned connection".into(),
                },
            },
        },
    ])?;
    let mut peer = Peer::accept(listener, 2)?;
    peer.welcome(DaemonPhase::Ready {})?;
    let (index4, timeline4) = peer.subscriptions()?;
    if peer.recv_act()? != (second, action) {
        return Err("expected the second action resent".into());
    }
    peer.index_snapshot(
        index4,
        vec![
            daemon(DaemonPhase::Ready {}),
            agent(),
            popup(false),
            shell(),
        ],
    )?;
    peer.timeline_snapshot(timeline4, "world")?;
    peer.ack(second)?;
    // 5: terminals change beside the agent.
    peer.send(ServerMsg::Delta {
        sub: index4,
        seq: 1,
        ops: vec![Op::Upsert(Box::new(popup(true))), Op::Remove(shell().key())],
    })?;
    // The marker that ends the consumer's loop.
    peer.send(ServerMsg::Delta {
        sub: index4,
        seq: 2,
        ops: vec![Op::Upsert(Box::new(daemon(DaemonPhase::ShuttingDown {})))],
    })?;
    // The client hangs up when dropped.
    loop {
        match wire::read::<ClientMsg>(&mut peer.reader) {
            Ok(Some(_)) => {}
            Ok(None) => return Ok(()),
            Err(e) => return Err(format!("expected the client to hang up: {e}")),
        }
    }
}

/// The view a fresh `Index` subscription with `rows` gives.
fn fresh_index(rows: Vec<Row>) -> View {
    let mut store = Store::new();
    let handle = TopicHandle(0);
    let sub = SubId(1);
    store.track(handle, Topic::Index {});
    store.apply(Event::Resubscribed { handle, sub }).unwrap();
    store
        .apply(Event::Topic {
            handle,
            msg: ServerMsg::Snapshot {
                sub,
                seq: 0,
                body: TopicSnapshot::Index { rows },
            },
        })
        .unwrap();
    store.get(handle).unwrap().view.clone()
}

/// Runs the script; `verbose` prints the client's events.
pub fn run(verbose: bool) -> Result<()> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let path = dir.path().join("chasmd.sock");
    let listener = UnixListener::bind(&path).map_err(|e| e.to_string())?;
    let peer = thread::spawn(move || script(&listener));

    let config = Config {
        channel: "scripted".into(),
        kind: ClientKind::App,
        build_id: "example".into(),
        build_seq: 1,
    };
    let (client, events) = Client::with_backoff(
        config,
        move || UnixStream::connect(&path),
        Duration::from_millis(10),
        Duration::from_millis(100),
    );
    let mut store = Store::new();
    let mut handles = Vec::new();
    for topic in [
        Topic::Index {},
        Topic::Timeline {
            session: session(),
            scope: ScopeId::Main {},
            tail: 2,
        },
    ] {
        let handle = client.subscribe(topic.clone());
        store.track(handle, topic);
        handles.push(handle);
    }
    let action_id = client.act(Action::Send {
        attachments: Vec::new(),
        session: session(),
        text: "hi".into(),
        mode: chasm_protocol::SendMode::Queue,
        consumes_draft_rev: None,
        from: None,
    });

    let mut acks = Vec::new();
    let mut second = None;
    let mut epoch_changed = false;
    let mut desyncs = Vec::new();
    let mut states = Vec::new();
    let mut saw_shell = false;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let event = match events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(event) => event,
            Err(RecvTimeoutError::Timeout) => return Err("timed out".into()),
            Err(RecvTimeoutError::Disconnected) => return Err("client stopped".into()),
        };
        if verbose {
            let line = format!("{event:?}");
            println!("{}", line.chars().take(140).collect::<String>());
        }
        match &event {
            Event::Ack { action_id, result } => acks.push((*action_id, result.clone())),
            Event::State(state) => states.push(state.clone()),
            _ => {}
        }
        // The resubscribed timeline's snapshot is the cue for the second
        // action.
        let cue = matches!(
            &event,
            Event::Topic { handle, msg: ServerMsg::Snapshot { .. } } if *handle == handles[1]
        );
        let applied = store.apply(event);
        if applied == Ok(Applied::EpochChanged) {
            epoch_changed = true;
        }
        if second.is_none()
            && cue
            && store
                .get(handles[1])
                .unwrap()
                .sub()
                .is_some_and(|s| s.0 >= 5)
        {
            second = Some(client.act(Action::Send {
                attachments: Vec::new(),
                session: session(),
                text: "again".into(),
                mode: chasm_protocol::SendMode::Queue,
                consumes_draft_rev: None,
                from: None,
            }));
        }
        if let Err(desync) = applied {
            if verbose {
                println!("  -> {desync}; resubscribing");
            }
            desyncs.push(desync.kind.clone());
            client.resync(desync.handle, desync.sub);
        }
        if let View::Index(rows) = &store.get(handles[0]).unwrap().view {
            saw_shell |= rows.get(&shell().key()) == Some(&shell());
        }
        let done = matches!(
            &store.get(handles[0]).unwrap().view,
            View::Index(rows) if rows.values().any(|r| matches!(r, Row::Daemon(d) if d.phase == DaemonPhase::ShuttingDown {}))
        );
        if done {
            break;
        }
    }
    drop(client);
    drop(events);
    peer.join().map_err(|_| "peer panicked".to_owned())??;

    let done = ActResult::Done {
        created: None,
        draft_rev: None,
    };
    let expected = second.map(|second| vec![(action_id, done.clone()), (second, done)]);
    if Some(&acks) != expected.as_ref() {
        return Err(format!("acks {acks:?}"));
    }
    if !epoch_changed {
        return Err("the store saw no epoch change".into());
    }
    if !reconnected(&states) {
        return Err(format!("unexpected states {states:?}"));
    }
    let index = &store.get(handles[0]).unwrap().view;
    if *index != fresh_index(final_index()) {
        return Err(format!("index {index:?}"));
    }
    if !saw_shell {
        return Err("the snapshot's shell was never shown".into());
    }
    let View::Timeline(view) = &store.get(handles[1]).unwrap().view else {
        return Err("no timeline".into());
    };
    let text = |pos| match &view.rows[&TimelinePos(pos)].item.body {
        ItemBody::AssistantText { text, .. } => text.clone(),
        _ => String::new(),
    };
    if text(10) != "Hello" || text(11) != "world" {
        return Err(format!("timeline {view:?}"));
    }
    use chasm_client::DesyncKind;
    if !matches!(
        desyncs.as_slice(),
        [
            DesyncKind::SeqGap {
                expected: 1,
                got: 5
            },
            DesyncKind::StalePage
        ]
    ) {
        return Err(format!("desyncs {desyncs:?}"));
    }
    run_workspace(verbose)
}

mod workspace {
    use chasm_protocol::layout::{
        Axis, Binding, LayoutRev, Node, Ratio, Window, WorkspaceSelection, WorktreeLayout,
    };
    use chasm_protocol::{DividerId, PaneId, ProjectId, Row, SessionId, TerminalId, WindowId};
    use chasm_protocol::{Key, Op, WorktreeRef};

    fn id(n: u128) -> ulid::Ulid {
        ulid::Ulid(0x0400 + n)
    }

    pub fn worktree(n: u8) -> WorktreeRef {
        WorktreeRef {
            project: ProjectId("p".into()),
            path: format!("/code/w{n}"),
        }
    }

    fn agent() -> Binding {
        Binding::Agent {
            session: SessionId(id(1)),
        }
    }

    fn terminal(n: u128) -> Binding {
        Binding::Terminal {
            terminal: TerminalId(id(10 + n)),
        }
    }

    fn window(w: u128, root: Node, selected: u128) -> Window {
        Window {
            id: WindowId(id(100 + w)),
            name: None,
            root,
            selected: PaneId(id(200 + selected)),
            zoomed: false,
        }
    }

    fn leaf(p: u128, binding: Binding) -> Node {
        Node::leaf(PaneId(id(200 + p)), binding)
    }

    fn layout(wt: u8, rev: u64, windows: Vec<Window>) -> Row {
        let active = windows.first().map(|w| w.id);
        Row::WorktreeLayout(WorktreeLayout {
            worktree: worktree(wt),
            rev: LayoutRev(rev),
            windows,
            active,
            previous: None,
        })
    }

    pub fn selection(rev: u64, wt: Option<u8>) -> Row {
        Row::WorkspaceSelection(WorkspaceSelection {
            rev: LayoutRev(rev),
            worktree: wt.map(worktree),
        })
    }

    /// Worktree 0 with an agent, worktree 1 with terminal 1, worktree 0
    /// selected.
    pub fn first() -> Vec<Row> {
        vec![
            layout(0, 1, vec![window(1, leaf(1, agent()), 1)]),
            layout(1, 1, vec![window(2, leaf(2, terminal(1)), 2)]),
            selection(1, Some(0)),
        ]
    }

    /// Worktree 0's agent split beside terminal 2, two edits on.
    pub fn split() -> Row {
        let root = Node::Split {
            divider: DividerId(id(300)),
            axis: Axis::LeftRight,
            ratio: Ratio::new(620).unwrap(),
            first: Box::new(leaf(1, agent())),
            second: Box::new(leaf(3, terminal(2))),
        };
        layout(0, 3, vec![window(1, root, 3)])
    }

    /// Worktree 0 with terminal 1 in a second window, worktree 1 gone.
    pub fn moved() -> Row {
        let Row::WorktreeLayout(mut l) = split() else {
            unreachable!()
        };
        l.rev = LayoutRev(4);
        l.windows.push(window(2, leaf(2, terminal(1)), 2));
        Row::WorktreeLayout(l)
    }

    pub fn deltas() -> Vec<Vec<Op>> {
        vec![
            vec![
                Op::Upsert(Box::new(split())),
                Op::Upsert(Box::new(selection(2, Some(1)))),
            ],
            // The terminal arrives in worktree 0 before worktree 1 goes.
            vec![
                Op::Upsert(Box::new(moved())),
                Op::Remove(Key::WorktreeLayout {
                    worktree: worktree(1),
                }),
            ],
        ]
    }

    /// The state after the first of [`deltas`].
    pub fn after_split() -> Vec<Row> {
        vec![split(), first()[1].clone(), selection(2, Some(1))]
    }

    /// The state after [`deltas`].
    pub fn middle() -> Vec<Row> {
        vec![moved(), selection(2, Some(1))]
    }

    /// Shows terminal 2 in worktree 1 while worktree 0 still has it.
    pub fn bad() -> Vec<Op> {
        vec![
            Op::Upsert(Box::new(selection(3, None))),
            Op::Upsert(Box::new(layout(
                1,
                5,
                vec![window(4, leaf(4, terminal(2)), 4)],
            ))),
        ]
    }

    /// After the resubscription: the selection goes, then the end marker.
    pub fn last() -> Vec<Op> {
        vec![Op::Remove(Key::WorkspaceSelection {})]
    }

    pub fn final_rows() -> Vec<Row> {
        vec![moved()]
    }
}

/// chasmd's side of the Workspace script.
fn workspace_script(listener: &UnixListener) -> Result<()> {
    let mut peer = Peer::accept(listener, 1)?;
    peer.welcome(DaemonPhase::Ready {})?;
    let sub = match peer.recv()? {
        ClientMsg::Subscribe {
            sub,
            topic: Topic::Workspace {},
        } => sub,
        other => return Err(format!("expected a Workspace Subscribe, got {other:?}")),
    };
    let snapshot = |sub, rows| ServerMsg::Snapshot {
        sub,
        seq: 0,
        body: TopicSnapshot::Workspace {
            ui_state: Some("blob".into()),
            config: None,
            profile: None,
            rows,
        },
    };
    peer.send(snapshot(sub, workspace::first()))?;
    for (seq, ops) in (1..).zip(workspace::deltas().into_iter().chain([workspace::bad()])) {
        peer.send(ServerMsg::Delta { sub, seq, ops })?;
    }
    let sub = peer.resubscribed(sub)?;
    peer.send(snapshot(sub, workspace::middle()))?;
    peer.send(ServerMsg::Delta {
        sub,
        seq: 1,
        ops: workspace::last(),
    })?;
    loop {
        match wire::read::<ClientMsg>(&mut peer.reader) {
            Ok(Some(_)) => {}
            Ok(None) => return Ok(()),
            Err(e) => return Err(format!("expected the client to hang up: {e}")),
        }
    }
}

/// The view a fresh `Workspace` subscription with `rows` gives.
fn fresh_workspace(rows: Vec<Row>) -> View {
    let mut store = Store::new();
    let handle = TopicHandle(0);
    let sub = SubId(1);
    store.track(handle, Topic::Workspace {});
    store.apply(Event::Resubscribed { handle, sub }).unwrap();
    store
        .apply(Event::Topic {
            handle,
            msg: ServerMsg::Snapshot {
                sub,
                seq: 0,
                body: TopicSnapshot::Workspace {
                    ui_state: Some("blob".into()),
                    config: None,
                    profile: None,
                    rows,
                },
            },
        })
        .unwrap();
    store.get(handle).unwrap().view.clone()
}

fn run_workspace(verbose: bool) -> Result<()> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let path = dir.path().join("chasmd.sock");
    let listener = UnixListener::bind(&path).map_err(|e| e.to_string())?;
    let peer = thread::spawn(move || workspace_script(&listener));
    let config = Config {
        channel: "scripted".into(),
        kind: ClientKind::App,
        build_id: "example".into(),
        build_seq: 1,
    };
    let (client, events) = Client::with_backoff(
        config,
        move || UnixStream::connect(&path),
        Duration::from_millis(10),
        Duration::from_millis(100),
    );
    let mut store = Store::new();
    let handle = client.subscribe(Topic::Workspace {});
    store.track(handle, Topic::Workspace {});

    let middle = fresh_workspace(workspace::middle());
    // Each distinct view the store shows, in order.
    let mut views: Vec<View> = Vec::new();
    let mut desyncs = Vec::new();
    let mut resubscribed = false;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let event = match events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(event) => event,
            Err(RecvTimeoutError::Timeout) => return Err("timed out".into()),
            Err(RecvTimeoutError::Disconnected) => return Err("client stopped".into()),
        };
        if verbose {
            let line = format!("{event:?}");
            println!("{}", line.chars().take(140).collect::<String>());
        }
        if matches!(event, Event::Resubscribed { .. }) && !desyncs.is_empty() {
            resubscribed = true;
        }
        let applied = store.apply(event);
        let view = &store.get(handle).unwrap().view;
        if applied == Ok(Applied::Changed(handle))
            && *view != View::Empty
            && views.last() != Some(view)
        {
            views.push(view.clone());
        }
        if let Err(desync) = applied {
            if verbose {
                println!("  -> {desync}; resubscribing");
            }
            // The bad delta changed nothing, not even its valid first op.
            if store.get(handle).unwrap().view != middle {
                return Err("a rejected delta changed the view".into());
            }
            desyncs.push(desync.kind.clone());
            client.resync(desync.handle, desync.sub);
        }
        let state = store.get(handle).unwrap();
        if resubscribed
            && state.is_current()
            && matches!(&state.view, View::Workspace(v) if v.selection.is_none())
        {
            break;
        }
    }
    drop(client);
    drop(events);
    peer.join().map_err(|_| "peer panicked".to_owned())??;

    let expected = [
        workspace::first(),
        workspace::after_split(),
        workspace::middle(),
        workspace::final_rows(),
    ]
    .map(fresh_workspace);
    if views != expected {
        return Err(format!("views {views:#?}"));
    }
    // Read directly, not only through the store's own snapshot path.
    let View::Workspace(split) = &views[1] else {
        unreachable!()
    };
    let wt0 = workspace::worktree(0);
    if split
        .selection
        .as_ref()
        .map(|s| (s.rev.0, s.worktree.clone()))
        != Some((2, Some(workspace::worktree(1))))
        || split.layouts[&wt0].rev.0 != 3
        || split.layouts[&wt0].windows[0].root.leaves().len() != 2
    {
        return Err(format!("after the split {split:?}"));
    }
    let view = &store.get(handle).unwrap().view;
    let View::Workspace(v) = view else {
        unreachable!()
    };
    if v.as_deref() != Some("blob") || v.layouts.len() != 1 {
        return Err(format!("workspace {v:?}"));
    }
    if !matches!(
        desyncs.as_slice(),
        [chasm_client::DesyncKind::LayoutInvalid(_)]
    ) {
        return Err(format!("desyncs {desyncs:?}"));
    }
    Ok(())
}

/// The client lost its first connection and became Ready on the next.
fn reconnected(states: &[ConnState]) -> bool {
    states
        .iter()
        .position(|s| *s == ConnState::Disconnected)
        .is_some_and(|at| states[at..].contains(&ConnState::Ready))
}
