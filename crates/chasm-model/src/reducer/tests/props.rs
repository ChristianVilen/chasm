//! fold(all) == fold(prefix) → checkpoint → fold(suffix), over generated
//! scripts.

use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;

use super::*;
use crate::event::RawJson;
use crate::event::TodoOp;
use crate::item::{FileStat, Todo, TodoStatus};
use crate::live::{RateLimitInfo, StepKind, StepState, UsageSnapshot};

/// One step of a script. The interpreter turns it into events that mostly
/// make sense for the script so far, and sometimes don't: stale turns,
/// requests of an earlier run, completions of closed items, repeats.
#[derive(Clone, Debug)]
enum Op {
    StartRun,
    EndRun(u8),
    StartTurn(u8),
    EndTurn(u8, u8),
    StartItem(u8, Option<u8>),
    Delta(u8, u8),
    Complete(u8, bool, u8),
    Result(u8, bool),
    Progress(u8, u8),
    OpenRequest(bool),
    ResolveRequest(u8, u8),
    Task(u8, u8, Option<u8>),
    TaskProgress(u8, u8),
    TaskStep(u8, u8),
    SubagentInfo(u8, u8),
    SubagentReported(u8, u8),
    Usage,
    Todos(u8, u8),
    Context(u8),
    RateLimit(u8),
    Retry(u8),
    Compacting,
    Compacted,
    CompactFailed,
    ContextReset,
    Raw,
    Repeat,
    ReplayEarlierRun(u8),
}

fn op() -> impl Strategy<Value = Op> {
    let b = any::<u8>;
    prop_oneof![
        2 => Just(Op::StartRun),
        1 => b().prop_map(Op::EndRun),
        3 => b().prop_map(Op::StartTurn),
        3 => (b(), b()).prop_map(|(a, c)| Op::EndTurn(a, c)),
        6 => (b(), proptest::option::weighted(0.3, b())).prop_map(|(a, c)| Op::StartItem(a, c)),
        6 => (b(), b()).prop_map(|(a, c)| Op::Delta(a, c)),
        6 => (b(), proptest::bool::weighted(0.3), b()).prop_map(|(a, c, d)| Op::Complete(a, c, d)),
        3 => (b(), any::<bool>()).prop_map(|(a, c)| Op::Result(a, c)),
        2 => (b(), b()).prop_map(|(a, c)| Op::Progress(a, c)),
        2 => proptest::bool::weighted(0.2).prop_map(Op::OpenRequest),
        2 => (b(), b()).prop_map(|(a, c)| Op::ResolveRequest(a, c)),
        3 => (b(), b(), proptest::option::of(b())).prop_map(|(a, c, d)| Op::Task(a, c, d)),
        1 => (b(), b()).prop_map(|(a, c)| Op::TaskProgress(a, c)),
        2 => (b(), b()).prop_map(|(a, c)| Op::TaskStep(a, c)),
        1 => (b(), b()).prop_map(|(a, c)| Op::SubagentInfo(a, c)),
        2 => (b(), b()).prop_map(|(a, c)| Op::SubagentReported(a, c)),
        1 => Just(Op::Usage),
        2 => (b(), b()).prop_map(|(a, c)| Op::Todos(a, c)),
        1 => b().prop_map(Op::Context),
        2 => b().prop_map(Op::RateLimit),
        2 => b().prop_map(Op::Retry),
        1 => Just(Op::Compacting),
        1 => Just(Op::Compacted),
        1 => Just(Op::CompactFailed),
        1 => Just(Op::ContextReset),
        1 => Just(Op::Raw),
        1 => Just(Op::Repeat),
        2 => b().prop_map(Op::ReplayEarlierRun),
    ]
}

fn script() -> impl Strategy<Value = Vec<Op>> {
    proptest::collection::vec(op(), 0..80)
}

const TEXTS: [&str; 4] = ["a", "é", "🙂 ok", ""];

struct Known {
    id: ItemId,
    kind: u8,
    scope: ScopeId,
    parent: Option<ItemId>,
}

#[derive(Default)]
struct Interp {
    events: Vec<(Evidence, CanonicalEvent)>,
    run: u32,
    turn: u32,
    items: Vec<Known>,
    requests: Vec<RequestId>,
    next: u32,
}

fn pick<T>(list: &[T], i: u8) -> Option<&T> {
    (!list.is_empty()).then(|| &list[i as usize % list.len()])
}

fn task_id(i: u8) -> TaskId {
    TaskId(format!("t{}", i % 3))
}

fn step_id(i: u8) -> ItemId {
    ItemId::tool(RunSeq(1), &format!("s{}", i % 4))
}

fn progress(n: u8) -> TaskProgress {
    TaskProgress {
        activity: n.is_multiple_of(2).then(|| format!("step {}", n % 5)),
        tool: n.is_multiple_of(3).then(|| "Read".to_owned()),
        steps: (!n.is_multiple_of(4)).then_some(u32::from(n)),
        tokens: n.is_multiple_of(5).then_some(u64::from(n) * 100),
    }
}

fn agent_info(n: u8) -> AgentInfo {
    AgentInfo {
        model: n.is_multiple_of(3).then(|| "claude-haiku".to_owned()),
        agent_type: n.is_multiple_of(4).then(|| "Explore".to_owned()),
        background: n.is_multiple_of(2),
        launch_ack: (n % 4 == 2).then(|| "launched".to_owned()),
        output_file: n.is_multiple_of(5).then(|| "/tmp/out".to_owned()),
        detached: n % 7 == 1,
        ..AgentInfo::default()
    }
}

impl Interp {
    fn run(ops: &[Op]) -> Vec<(Evidence, CanonicalEvent)> {
        let mut it = Interp::default();
        for op in ops {
            it.op(op);
        }
        it.events
    }

    fn push(&mut self, event: CanonicalEvent) {
        let n = self.events.len() as u64;
        let ev = Evidence {
            pos: SpoolPos {
                run: RunSeq(self.run.max(1)),
                file: SpoolFile::Out,
                offset: n * 64,
                len: 64,
            },
            at_ms: 1_000 + n as i64,
        };
        self.events.push((ev, event));
    }

    fn fresh(&mut self, prefix: &str) -> String {
        self.next += 1;
        format!("{prefix}{}", self.next)
    }

    fn new_item(&mut self, kind: u8, agent: Option<u8>) -> usize {
        let kind = kind % 4;
        let id = match kind {
            0 | 1 => ItemId::message_block(RunSeq(1), &self.fresh("m"), 0),
            _ => ItemId::tool(RunSeq(1), &self.fresh("toolu_")),
        };
        let (scope, parent) = match agent {
            Some(t) => (
                ScopeId::Agent { task: task_id(t) },
                Some(ItemId::tool(RunSeq(1), &format!("sub{}", t % 3))),
            ),
            None => (ScopeId::Main {}, None),
        };
        self.items.push(Known {
            id,
            kind,
            scope,
            parent,
        });
        self.items.len() - 1
    }

    fn op(&mut self, op: &Op) {
        let run = RunSeq(self.run);
        match *op {
            Op::StartRun => {
                self.run += 1;
                self.turn = 0;
                // Item IDs don't recur across runs, not even one a task
                // named for a launch item that never came.
                self.items.clear();
                self.next += 1;
                self.push(CanonicalEvent::RunStarted {
                    run: RunSeq(self.run),
                    provider_session: (self.run % 2 == 1).then(|| format!("ps{}", self.run)),
                });
            }
            Op::EndRun(o) => {
                let outcome = match o % 3 {
                    0 => RunOutcome::Exited {
                        status: Some(0),
                        signal: None,
                    },
                    1 => RunOutcome::Interrupted {
                        reason: crate::event::InterruptReason::ShimCrash,
                    },
                    _ => RunOutcome::SpawnFailed {
                        message: "no".into(),
                    },
                };
                self.push(CanonicalEvent::RunEnded { outcome });
            }
            Op::StartTurn(c) => {
                self.turn += 1;
                let cause = match c % 4 {
                    0 | 1 => TurnCause::Prompt {
                        action: None,
                        message: None,
                    },
                    2 => TurnCause::Steer { action: None },
                    _ => TurnCause::Task { task: task_id(c) },
                };
                self.push(CanonicalEvent::TurnStarted {
                    turn: TurnId { run, n: self.turn },
                    cause,
                });
            }
            Op::EndTurn(back, o) => {
                let outcome = match o % 4 {
                    0 | 1 => TurnOutcome::Completed {},
                    2 => TurnOutcome::Interrupted {},
                    _ => TurnOutcome::Error {
                        message: "boom".into(),
                    },
                };
                self.push(CanonicalEvent::TurnEnded {
                    turn: TurnId {
                        run,
                        n: self.turn.saturating_sub(u32::from(back % 4 / 3)),
                    },
                    outcome,
                });
            }
            Op::StartItem(kind, agent) => {
                let ix = self.new_item(kind, agent);
                let k = &self.items[ix];
                let kind = match k.kind {
                    0 => ItemKind::AssistantText {},
                    1 => ItemKind::Reasoning {},
                    2 => ItemKind::ToolCall {
                        tool: ToolKind::Bash,
                        name: "Bash".to_owned(),
                    },
                    _ => ItemKind::Subagent {},
                };
                self.push(CanonicalEvent::ItemStarted {
                    id: k.id.clone(),
                    kind,
                    scope: k.scope.clone(),
                    parent: k.parent.clone(),
                });
            }
            Op::Delta(i, t) => {
                let Some(k) = pick(&self.items, i) else {
                    return;
                };
                let delta = if k.kind < 2 {
                    Delta::Text {
                        text: TEXTS[t as usize % TEXTS.len()].into(),
                    }
                } else {
                    Delta::ToolInput {
                        partial_json: "{\"a".into(),
                    }
                };
                self.push(CanonicalEvent::ItemDelta {
                    id: k.id.clone(),
                    delta,
                });
            }
            Op::Complete(i, fresh, t) => {
                let ix = if fresh || self.items.is_empty() {
                    self.new_item(i, None)
                } else {
                    i as usize % self.items.len()
                };
                let k = &self.items[ix];
                let body = match k.kind {
                    0 => ItemBody::AssistantText {
                        text: format!("final {}", TEXTS[t as usize % TEXTS.len()]),
                        resume_at: None,
                    },
                    1 => ItemBody::Reasoning {
                        text: "thought".into(),
                    },
                    2 => ItemBody::ToolCall {
                        tool: ToolKind::Bash,
                        name: "Bash".into(),
                        input: serde_json::json!({ "command": "ls" }),
                        result: (t % 5 == 0).then(|| ok("inline")),
                        ended_ms: None,
                        live_tail: None,
                    },
                    _ => ItemBody::Subagent {
                        // Some name their task, as Codex's do.
                        task: (t % 3 == 1).then(|| task_id(t / 3)),
                        description: "d".into(),
                        prompt: "p".into(),
                        result: (t % 5 == 0).then(|| ok("inline")),
                        ended_ms: None,
                        agent: agent_info(t),
                    },
                };
                self.push(CanonicalEvent::ItemCompleted {
                    item: Item {
                        id: k.id.clone(),
                        scope: k.scope.clone(),
                        parent: k.parent.clone(),
                        turn: None,
                        status: if t % 7 == 0 {
                            ItemStatus::Interrupted
                        } else {
                            ItemStatus::Complete
                        },
                        at_ms: 5,
                        body,
                    },
                });
            }
            Op::Result(i, err) => {
                let Some(k) = pick(&self.items, i) else {
                    return;
                };
                let result = ToolResult {
                    outcome: if err {
                        ToolOutcome::Error
                    } else {
                        ToolOutcome::Success
                    },
                    preview: "out".into(),
                    full: None,
                    patch: Vec::new(),
                    exit_code: None,
                };
                self.push(CanonicalEvent::ItemResult {
                    id: k.id.clone(),
                    result,
                });
            }
            Op::Progress(i, t) => {
                let Some(k) = pick(&self.items, i) else {
                    return;
                };
                self.push(CanonicalEvent::ToolProgress {
                    id: k.id.clone(),
                    tail: format!("line {}\n", t % 3),
                });
            }
            Op::OpenRequest(stale) => {
                let run = if stale {
                    RunSeq(self.run.saturating_sub(1))
                } else {
                    run
                };
                let id = RequestId {
                    run,
                    provider: self.fresh("perm-"),
                };
                self.requests.push(id.clone());
                self.push(CanonicalEvent::RequestOpened {
                    id,
                    req: Request::Approval {
                        tool: "Bash".into(),
                        input: serde_json::json!({}),
                        // Some name a step, taken or not.
                        item: (self.events.len().is_multiple_of(2))
                            .then(|| step_id(self.events.len() as u8)),
                        always: None,
                        options: None,
                        // Some a subagent asks, known or not.
                        subagent: (self.events.len().is_multiple_of(3))
                            .then(|| task_id(self.events.len() as u8)),
                    },
                });
            }
            Op::ResolveRequest(i, how) => {
                let Some(id) = pick(&self.requests, i).cloned() else {
                    return;
                };
                if how % 5 == 0 {
                    // The open, replayed.
                    self.push(CanonicalEvent::RequestOpened {
                        id,
                        req: Request::Question { questions: vec![] },
                    });
                    return;
                }
                let how = match how % 4 {
                    0 | 1 => Resolution::Approved {
                        action: None,
                        always: false,
                        rules: Vec::new(),
                        mode: None,
                    },
                    2 => Resolution::Denied {
                        action: None,
                        message: Some("no".into()),
                    },
                    _ => Resolution::Cancelled {},
                };
                self.push(CanonicalEvent::RequestResolved { id, how });
            }
            Op::Task(t, status, item) => {
                // Some name the launch item still to come.
                let item = item.and_then(|i| match i % 4 {
                    3 => Some(ItemId::tool(RunSeq(1), &format!("toolu_{}", self.next + 1))),
                    _ => pick(&self.items, i).map(|k| k.id.clone()),
                });
                self.push(CanonicalEvent::TaskUpdated {
                    task: TaskState {
                        started_ms: None,
                        backgrounded: status / 4 % 2 == 1,
                        id: task_id(t),
                        kind: TaskKind::Subagent,
                        description: "task".into(),
                        status: match status % 4 {
                            0 | 1 => TaskStatus::Running,
                            2 => TaskStatus::Completed,
                            _ => TaskStatus::Failed,
                        },
                        item,
                        parent: (status / 32 % 4 == 3).then(|| task_id(t.wrapping_add(1))),
                        model: (status / 8 % 3 == 0).then(|| "sonnet".to_owned()),
                        agent_type: None,
                        progress: progress(status / 8),
                        tape: Default::default(),
                    },
                });
            }
            Op::TaskProgress(t, n) => self.push(CanonicalEvent::TaskProgress {
                task: task_id(t),
                progress: progress(n),
            }),
            Op::TaskStep(t, n) => self.push(CanonicalEvent::TaskStep {
                task: task_id(t),
                step: step_id(n),
                kind: match n / 4 % 6 {
                    0 => None,
                    1 => Some(StepKind::Read),
                    2 => Some(StepKind::Search),
                    3 => Some(StepKind::Command),
                    4 => Some(StepKind::Edit),
                    _ => Some(StepKind::Other),
                },
                state: match n / 24 % 4 {
                    0 | 1 => StepState::Running,
                    2 => StepState::Done,
                    _ => StepState::Failed,
                },
            }),
            Op::SubagentInfo(i, n) => {
                let Some(k) = pick(&self.items, i) else {
                    return;
                };
                self.push(CanonicalEvent::SubagentInfo {
                    id: k.id.clone(),
                    agent: agent_info(n),
                });
            }
            Op::SubagentReported(t, n) => self.push(CanonicalEvent::SubagentReported {
                task: task_id(t),
                text: (n % 2 == 0).then(|| format!("report {}", n % 3)),
                stats: SubagentStats {
                    duration_ms: (n % 3 == 0).then_some(i64::from(n)),
                    steps: (n % 4 == 0).then_some(u32::from(n)),
                    tokens: None,
                    files: (0..n % 3)
                        .map(|f| FileStat {
                            path: format!("src/{f}.rs"),
                            added: u32::from(n),
                            removed: 1,
                        })
                        .collect(),
                    ..SubagentStats::default()
                },
            }),
            Op::Usage => self.push(CanonicalEvent::Usage {
                usage: UsageSnapshot {
                    input_tokens: self.events.len() as u64,
                    cost_usd: Some(0.25),
                    ..UsageSnapshot::default()
                },
            }),
            Op::Todos(i, s) => {
                let id = format!("{}", i % 4);
                let status = [
                    TodoStatus::Pending,
                    TodoStatus::InProgress,
                    TodoStatus::Completed,
                ][s as usize % 3];
                let todo = |n: u8| Todo {
                    content: format!("step {n}"),
                    status,
                    active_form: None,
                };
                let op = match s % 4 {
                    0 => TodoOp::Replace {
                        todos: (0..i % 3).map(todo).collect(),
                    },
                    1 => TodoOp::Create { id, todo: todo(i) },
                    2 => TodoOp::Update {
                        id,
                        content: None,
                        status: Some(status),
                        active_form: None,
                    },
                    _ => TodoOp::Delete { id },
                };
                self.push(CanonicalEvent::Todos { op });
            }
            Op::Context(i) => self.push(CanonicalEvent::Context {
                model: (i % 3 == 0).then(|| format!("model-{}", i % 2)),
                tokens: (i % 2 == 0).then_some(u64::from(i) * 100),
                window: (i % 5 == 0).then_some(200_000),
            }),
            Op::RateLimit(i) => {
                let status = [
                    "allowed",
                    "allowed_warning",
                    "rejected",
                    "rejected",
                    "unknown",
                ];
                // Around the evidence times, which start at 1000.
                let resets = [None, Some(9), Some(1_050), Some(1_400), Some(5_000)];
                self.push(CanonicalEvent::RateLimit {
                    limit: RateLimitInfo {
                        status: status[i as usize % status.len()].into(),
                        resets_at_ms: resets[i as usize / status.len() % resets.len()],
                        windows: Vec::new(),
                    },
                });
            }
            Op::Retry(n) => self.push(retry(Some(u64::from(n) + 1))),
            Op::Compacting => self.push(CanonicalEvent::Compacting {}),
            Op::Compacted => self.push(CanonicalEvent::Compacted {
                pre_tokens: Some(10),
                post_tokens: None,
            }),
            Op::CompactFailed => self.push(CanonicalEvent::CompactFailed { message: None }),
            Op::ContextReset => self.push(CanonicalEvent::ContextReset {
                cause: crate::ResetCause::Clear,
            }),
            Op::Raw => {
                let at = SpoolPos {
                    run: RunSeq(self.run.max(1)),
                    file: SpoolFile::Out,
                    offset: self.events.len() as u64 * 64,
                    len: 64,
                };
                let json = serde_json::value::RawValue::from_string(r#"{"type":"x"}"#.into());
                self.push(CanonicalEvent::Raw {
                    at,
                    json: RawJson(json.unwrap()),
                });
            }
            Op::Repeat => {
                if let Some(last) = self.events.last().cloned() {
                    self.events.push(last);
                }
            }
            Op::ReplayEarlierRun(i) => {
                let earlier: Vec<_> = self
                    .events
                    .iter()
                    .filter(|(ev, _)| ev.pos.run.0 < self.run)
                    .cloned()
                    .collect();
                if let Some(e) = pick(&earlier, i).cloned() {
                    self.events.push(e);
                }
            }
        }
    }
}

/// A checkpoint taken after event `at`.
struct Checkpoint {
    at: usize,
    state: String,
    committed: Rows,
    holds_open_items: bool,
}

struct Outcome {
    state: State,
    committed: Rows,
    view: Rows,
    checkpoints: Vec<Checkpoint>,
}

fn fold(events: &[(Evidence, CanonicalEvent)], mut state: State, mut committed: Rows) -> Outcome {
    let mut view = committed.clone();
    let mut checkpoints = Vec::new();
    for (at, (ev, event)) in events.iter().enumerate() {
        let changes = state.apply(ev, event.clone());
        view.view(&changes);
        committed.commit(&changes);
        assert_invariants(&state, &committed);
        if state.at_watermark() {
            // Every item is in its committed form: nothing lives only in
            // memory.
            assert_eq!(view, committed, "view and cache differ at a watermark");
            checkpoints.push(Checkpoint {
                at,
                state: serde_json::to_string(&state).unwrap(),
                committed: committed.clone(),
                holds_open_items: !state.open.is_empty(),
            });
        }
    }
    Outcome {
        state,
        committed,
        view,
        checkpoints,
    }
}

fn assert_invariants(state: &State, committed: &Rows) {
    let live = state.live();
    let open_requests: Vec<_> = state
        .open
        .iter()
        .filter_map(|o| match &o.item.body {
            ItemBody::Request { id, .. } => Some(id.clone()),
            _ => None,
        })
        .collect();
    let live_requests: Vec<_> = live.open_requests.iter().map(|r| r.id.clone()).collect();
    assert_eq!(open_requests, live_requests);
    match live.run {
        RunState::Running { run } => {
            assert!(live_requests.iter().all(|r| r.run == run));
            assert!(live.rate_limit_rejection.iter().all(|e| e.run == run));
        }
        _ => {
            assert_eq!(live.rate_limit_rejection, None);
            assert!(state.open.is_empty());
            assert_eq!(live.turn, TurnState::Idle {});
            assert!(live.tasks.iter().all(|t| t.status != TaskStatus::Running));
        }
    }
    if let TurnState::Running { .. } = live.turn {
        assert_eq!(live.last_turn_end, None);
    } else {
        assert!(live.provider_retry.is_none());
    }
    assert!(state.open.windows(2).all(|w| w[0].seq < w[1].seq));
    // A subagent's report is in the main timeline, in no turn, and names
    // the task its ID does; its launch item, if open, has ended.
    for (_, item) in committed.0.values() {
        if let ItemBody::SubagentReport { task, launch, .. } = &item.body {
            assert_eq!(item.scope, ScopeId::Main {});
            assert_eq!(item.turn, None);
            assert!(item.id.to_string().ends_with(&format!(":{}", task.0)));
            for open in state
                .open
                .iter()
                .filter(|o| Some(&o.item.id) == launch.as_ref())
            {
                assert!(
                    matches!(
                        &open.item.body,
                        ItemBody::Subagent { ended_ms: Some(_), agent, .. }
                            if agent.report.as_ref() == Some(&item.id)
                    ) || !matches!(&open.item.body, ItemBody::Subagent { task: Some(t), .. } if t == task),
                    "{} outlives its report",
                    open.item.id
                );
            }
        }
    }
    // A tape counts every step it keeps, and only a running task has
    // steps under way.
    for task in &live.tasks {
        assert!(task.tape.total() as usize >= task.tape.steps.len());
        let under_way = state.steps.get(&task.id);
        if task.status == TaskStatus::Running {
            assert!(task.tape.steps.len() <= crate::live::STEP_TAPE_MAX);
            // Each step under way is one of its tape, as its kind.
            for at in under_way.into_iter().flat_map(|steps| steps.values()) {
                let step = task.tape.get(at.nth).expect("kept");
                assert!(step.state.is_under_way() || step.state == StepState::Denied);
                assert_eq!(step.kind, at.kind);
            }
        } else {
            assert!(task.tape.steps.len() <= crate::live::STEP_TAPE_ENDED_MAX);
            assert!(under_way.is_none());
        }
    }
    // A request never goes from resolved back to open.
    for (_, item) in committed.0.values() {
        if let ItemBody::Request {
            id,
            resolution: Some(_),
            ..
        } = &item.body
        {
            assert!(!live.open_requests.iter().any(|r| &r.id == id));
        }
    }
}

fn check_script(ops: &[Op]) -> usize {
    let events = Interp::run(ops);
    let all = fold(&events, State::default(), Rows::default());
    let mut interior_open = 0;
    for cp in &all.checkpoints {
        let state: State = serde_json::from_str(&cp.state).unwrap();
        let resumed = fold(&events[cp.at + 1..], state, cp.committed.clone());
        assert_eq!(
            resumed.state, all.state,
            "state after resuming at {}",
            cp.at
        );
        assert_eq!(
            resumed.committed, all.committed,
            "cache after resuming at {}",
            cp.at
        );
        if cp.holds_open_items && cp.at + 1 < events.len() {
            interior_open += 1;
        }
    }
    // What streamed and what was committed agree on every final item.
    for (id, row) in &all.committed.0 {
        assert_eq!(all.view.0.get(id), Some(row));
    }
    interior_open
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn checkpoint_then_suffix_equals_one_fold(ops in script()) {
        check_script(&ops);
    }
}

/// A background task ends, making its report, before naming its launch
/// item; the item gets a result of its own; then the task names it.
#[test]
fn a_report_never_claims_a_launch_that_reported_in_its_result() {
    check_script(&[
        Op::StartRun,
        Op::StartTurn(0),
        Op::StartItem(3, None),
        Op::Task(2, 6, None),
        Op::Result(0, false),
        Op::Task(2, 0, Some(0)),
    ]);
}

/// A background task names its launch item and ends before the item
/// starts.
#[test]
fn a_launch_starting_after_its_report_has_ended() {
    check_script(&[
        Op::StartRun,
        Op::Task(0, 6, Some(3)),
        Op::StartItem(3, None),
    ]);
}

/// Guards against the property passing vacuously: generated scripts often
/// checkpoint mid-run while items await results or answers.
#[test]
fn checkpoints_often_carry_open_items() {
    let mut runner = TestRunner::deterministic();
    let strategy = script();
    let mut with_open = 0;
    for _ in 0..200 {
        let ops = strategy.new_tree(&mut runner).unwrap().current();
        if check_script(&ops) > 0 {
            with_open += 1;
        }
    }
    assert!(with_open > 60, "only {with_open} of 200 scripts");
}
