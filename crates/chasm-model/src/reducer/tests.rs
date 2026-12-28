use std::collections::BTreeMap;

use serde_json::json;

use super::*;
use crate::event::{PermissionRule, RunOutcome, TurnCause};
use crate::id::{RequestId, TaskId};
use crate::item::{AgentInfo, SubagentStats, ToolKind};
use crate::live::{PlanSpan, PlanWindow, TaskKind, TaskProgress, TaskState};
use crate::spool::SpoolFile;

mod props;
mod subagents;

/// What a consumer holds: the latest form of every item it was handed.
#[derive(Clone, Debug, Default, PartialEq)]
struct Rows(BTreeMap<ItemId, (ItemSeq, Item)>);

impl Rows {
    /// Applies changes as the timeline does: every upsert, and appends
    /// checked against the text it extends.
    fn view(&mut self, changes: &[ItemChange]) {
        for change in changes {
            match change {
                ItemChange::Upsert { seq, item } => self.upsert(*seq, item),
                ItemChange::Append {
                    id,
                    scope,
                    base_len,
                    text,
                } => {
                    let (_, item) = self.0.get_mut(id).expect("append to an unknown item");
                    assert_eq!(&item.scope, scope);
                    assert_eq!(item.status, ItemStatus::Streaming, "append to {id}");
                    let (ItemBody::AssistantText { text: buf, .. }
                    | ItemBody::Reasoning { text: buf }) = &mut item.body
                    else {
                        panic!("append to a non-text item {id}");
                    };
                    assert_eq!(buf.len(), *base_len, "append base of {id}");
                    buf.push_str(text);
                }
            }
        }
    }

    /// Applies changes as the cache does: only committable upserts.
    fn commit(&mut self, changes: &[ItemChange]) {
        for change in changes {
            if let ItemChange::Upsert { seq, item } = change
                && item.status != ItemStatus::Streaming
            {
                self.upsert(*seq, item);
            }
        }
    }

    fn upsert(&mut self, seq: ItemSeq, item: &Item) {
        match self.0.get_mut(&item.id) {
            Some(row) => {
                assert_eq!(row.0, seq, "{} changed seq", item.id);
                row.1 = item.clone();
            }
            None => {
                self.0.insert(item.id.clone(), (seq, item.clone()));
            }
        }
    }

    fn get(&self, id: &ItemId) -> &Item {
        &self.0.get(id).unwrap_or_else(|| panic!("no item {id}")).1
    }

    /// `state`, committed with these rows, serialized and restored.
    fn restored(&self, state: &State) -> State {
        self.restore(&serde_json::to_string(state).unwrap())
    }

    fn restore(&self, state: &str) -> State {
        let mut state: State = serde_json::from_str(state).unwrap();
        if let Some(from) = state.closed_from() {
            let ids = self.0.iter().filter(|(_, (seq, _))| *seq >= from);
            state.restore_closed(ids.map(|(id, _)| id.clone()));
        }
        state
    }

    fn in_order(&self) -> Vec<&Item> {
        let mut rows: Vec<_> = self.0.values().collect();
        rows.sort_by_key(|(seq, _)| *seq);
        rows.into_iter().map(|(_, item)| item).collect()
    }
}

/// Folds events, giving each the next evidence position.
struct Fold {
    state: State,
    view: Rows,
    run: u32,
    offset: u64,
}

impl Fold {
    fn new() -> Self {
        Fold {
            state: State::default(),
            view: Rows::default(),
            run: 1,
            offset: 0,
        }
    }

    /// Folds `event` as evidence of the latest run started.
    fn ev(&mut self, event: CanonicalEvent) -> Vec<ItemChange> {
        if let CanonicalEvent::RunStarted { run, .. } = &event {
            self.run = self.run.max(run.0);
        }
        self.ev_in(self.run, event)
    }

    fn ev_in(&mut self, run: u32, event: CanonicalEvent) -> Vec<ItemChange> {
        let ev = evidence(run, self.offset);
        self.offset += 100;
        let changes = self.state.apply(&ev, event);
        self.view.view(&changes);
        changes
    }

    fn live(&self) -> &LiveState {
        self.state.live()
    }

    /// The evidence time of the event folded last.
    fn at_ms_of_last(&self) -> i64 {
        evidence(self.run, self.offset - 100).at_ms
    }
}

fn evidence(run: u32, offset: u64) -> Evidence {
    Evidence {
        pos: SpoolPos {
            run: RunSeq(run),
            file: SpoolFile::Out,
            offset,
            len: 10,
        },
        at_ms: 1_000 + offset as i64,
    }
}

fn run_started(run: u32) -> CanonicalEvent {
    CanonicalEvent::RunStarted {
        run: RunSeq(run),
        provider_session: Some(format!("ps-{run}")),
    }
}

fn turn(run: u32, n: u32) -> TurnId {
    TurnId {
        run: RunSeq(run),
        n,
    }
}

fn turn_started(run: u32, n: u32, cause: TurnCause) -> CanonicalEvent {
    CanonicalEvent::TurnStarted {
        turn: turn(run, n),
        cause,
    }
}

fn prompt() -> TurnCause {
    TurnCause::Prompt {
        action: None,
        message: None,
    }
}

fn turn_ended(run: u32, n: u32, outcome: TurnOutcome) -> CanonicalEvent {
    CanonicalEvent::TurnEnded {
        turn: turn(run, n),
        outcome,
    }
}

fn run_ended() -> CanonicalEvent {
    CanonicalEvent::RunEnded {
        outcome: RunOutcome::Exited {
            status: Some(0),
            signal: None,
        },
    }
}

fn started(id: &ItemId, kind: ItemKind, scope: ScopeId, parent: Option<ItemId>) -> CanonicalEvent {
    CanonicalEvent::ItemStarted {
        id: id.clone(),
        kind,
        scope,
        parent,
    }
}

fn text_delta(id: &ItemId, text: &str) -> CanonicalEvent {
    CanonicalEvent::ItemDelta {
        id: id.clone(),
        delta: Delta::Text { text: text.into() },
    }
}

fn completed(
    id: &ItemId,
    scope: ScopeId,
    parent: Option<ItemId>,
    body: ItemBody,
) -> CanonicalEvent {
    CanonicalEvent::ItemCompleted {
        item: Item {
            id: id.clone(),
            scope,
            parent,
            turn: None,
            status: ItemStatus::Complete,
            at_ms: 7,
            body,
        },
    }
}

fn text(text: &str) -> ItemBody {
    ItemBody::AssistantText {
        text: text.into(),
        resume_at: None,
    }
}

fn bash(cmd: &str) -> ItemBody {
    ItemBody::ToolCall {
        tool: ToolKind::Bash,
        name: "Bash".into(),
        input: json!({ "command": cmd }),
        result: None,
        ended_ms: None,
        live_tail: None,
        waited_ms: 0,
    }
}

fn ok(preview: &str) -> ToolResult {
    ToolResult {
        outcome: ToolOutcome::Success,
        preview: preview.into(),
        full: None,
        patch: Vec::new(),
        exit_code: None,
        images: Vec::new(),
    }
}

fn main() -> ScopeId {
    ScopeId::Main {}
}

fn request(run: u32, provider: &str) -> RequestId {
    RequestId {
        run: RunSeq(run),
        provider: provider.into(),
    }
}

fn approval() -> Request {
    Request::Approval {
        tool: "Bash".into(),
        input: json!({ "command": "rm -rf build" }),
        item: None,
        always: None,
        options: None,
        subagent: None,
        flagged: None,
    }
}

fn result_of(item: &Item) -> Option<&ToolResult> {
    match &item.body {
        ItemBody::ToolCall { result, .. } | ItemBody::Subagent { result, .. } => result.as_ref(),
        _ => None,
    }
}

fn notices(rows: &Rows) -> Vec<Notice> {
    rows.in_order()
        .into_iter()
        .filter_map(|item| match &item.body {
            ItemBody::Notice { notice } => Some(notice.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn deltas_stream_then_the_completed_item_replaces_them() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let msg = ItemId::message_block(RunSeq(1), "m1", 0);
    f.ev(started(&msg, ItemKind::AssistantText {}, main(), None));
    f.ev(text_delta(&msg, "hé"));
    let changes = f.ev(text_delta(&msg, "llo"));
    assert_eq!(
        changes,
        [ItemChange::Append {
            id: msg.clone(),
            scope: main(),
            base_len: 3,
            text: "llo".into(),
        }]
    );
    assert!(!f.state.at_watermark());

    // The final text differs from the deltas; it wins.
    f.ev(completed(&msg, main(), None, text("hello, world")));
    let item = f.view.get(&msg);
    assert_eq!(item.body, text("hello, world"));
    assert_eq!(item.status, ItemStatus::Complete);
    assert_eq!(item.turn, Some(turn(1, 1)));
    assert!(f.state.at_watermark());

    // A late start or delta can't reopen it.
    assert!(
        f.ev(started(&msg, ItemKind::AssistantText {}, main(), None))
            .is_empty()
    );
    assert!(f.ev(text_delta(&msg, "!")).is_empty());
    assert!(
        f.ev(completed(&msg, main(), None, text("other")))
            .is_empty()
    );
}

#[test]
fn plan_deltas_update_one_row_until_the_final_markdown_replaces_them() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let id = ItemId::message_block(RunSeq(1), "plan", 0);
    let plan = |markdown: &str| ItemBody::Plan {
        markdown: markdown.into(),
    };
    f.ev(started(&id, ItemKind::Plan {}, main(), None));
    f.ev(text_delta(&id, "# Draft\n"));
    f.ev(text_delta(&id, "- Inspect"));
    assert_eq!(f.view.get(&id).body, plan("# Draft\n- Inspect"));
    assert_eq!(f.view.get(&id).status, ItemStatus::Streaming);
    f.ev(completed(&id, main(), None, plan("# Final")));
    assert_eq!(f.view.get(&id).body, plan("# Final"));
    assert_eq!(f.view.get(&id).status, ItemStatus::Complete);
    assert!(f.ev(text_delta(&id, " late")).is_empty());
}

#[test]
fn interrupt_ends_streaming_items_and_leaves_a_notice() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let msg = ItemId::message_block(RunSeq(1), "m1", 0);
    f.ev(started(&msg, ItemKind::AssistantText {}, main(), None));
    f.ev(text_delta(&msg, "Let me"));
    f.ev(turn_ended(1, 1, TurnOutcome::Interrupted {}));

    let item = f.view.get(&msg);
    assert_eq!(item.status, ItemStatus::Interrupted);
    assert_eq!(item.body, text("Let me"));
    assert_eq!(notices(&f.view), [Notice::Interrupted {}]);
    assert_eq!(f.live().turn, TurnState::Idle {});
    assert_eq!(f.live().last_turn, Some(turn(1, 1)));
    assert!(f.state.at_watermark());

    // The session goes on with a new turn.
    f.ev(turn_started(1, 2, prompt()));
    assert!(matches!(f.live().turn, TurnState::Running { turn: t, .. } if t == turn(1, 2)));
}

#[test]
fn a_turn_error_stays_with_the_live_state_until_the_next_turn() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let message = "overloaded".to_owned();
    f.ev(turn_ended(
        1,
        1,
        TurnOutcome::Error {
            message: message.clone(),
        },
    ));
    assert_eq!(f.live().turn, TurnState::Idle {});
    assert_eq!(f.live().last_turn_error, Some(message));

    f.ev(turn_started(1, 2, prompt()));
    assert_eq!(f.live().last_turn_error, None);
    f.ev(turn_ended(1, 2, TurnOutcome::Completed {}));
    assert_eq!(f.live().last_turn_error, None);
}

#[test]
fn pending_steers_clear_independently_on_pickup_refusal_and_turn_end() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let steer = |f: &mut Fold, n, action| {
        f.ev(turn_started(
            1,
            n,
            TurnCause::Steer {
                action: Some(action),
            },
        ));
        f.ev(CanonicalEvent::SteerPending {
            turn: turn(1, n),
            action,
        });
    };
    let a = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
    let b = "01ARZ3NDEKTSV4RRFFQ69G5FAW".parse().unwrap();
    let c = "01ARZ3NDEKTSV4RRFFQ69G5FAX".parse().unwrap();
    steer(&mut f, 2, a);
    steer(&mut f, 3, b);
    steer(&mut f, 4, c);
    // Resume from a checkpoint between writing the steers and their echoes.
    f.state = f.view.restored(&f.state);
    let pending = |f: &Fold| {
        f.live()
            .pending_steers
            .iter()
            .map(|p| p.action)
            .collect::<Vec<_>>()
    };
    assert_eq!(pending(&f), [a, b, c]);
    f.ev(turn_ended(
        1,
        3,
        TurnOutcome::Error {
            message: "no".into(),
        },
    ));
    assert_eq!(pending(&f), [a, c]);
    for _ in 0..2 {
        assert!(
            f.ev(CanonicalEvent::UserMessageRecorded { action: a })
                .is_empty()
        );
        assert_eq!(pending(&f), [c]);
    }
    for n in [1, 2, 4] {
        f.ev(turn_ended(1, n, TurnOutcome::Interrupted {}));
    }
    assert!(pending(&f).is_empty());
    f.ev(turn_started(1, 5, prompt()));
    steer(&mut f, 6, a);
    f.ev(run_ended());
    assert!(pending(&f).is_empty());
}

#[test]
fn steering_prompts_link_to_the_turn_they_replaced_across_replay() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    for n in 2..=3 {
        f.ev(turn_started(1, n, TurnCause::Steer { action: None }));
        f.state = f.view.restored(&f.state);
        let id = ItemId::user(&n.to_string());
        f.ev(completed(&id, main(), None, user("continue")));
        assert_eq!(f.view.get(&id).turn, Some(turn(1, n)));
        assert!(matches!(
            f.view.get(&id).body,
            ItemBody::UserMessage { steers: Some(previous), .. } if previous == turn(1, n - 1)
        ));
    }
}

#[test]
fn steer_supersedes_the_running_turn() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let first = ItemId::message_block(RunSeq(1), "m1", 0);
    f.ev(started(&first, ItemKind::AssistantText {}, main(), None));
    f.ev(text_delta(&first, "Working"));
    let steer = TurnCause::Steer { action: None };
    f.ev(turn_started(1, 2, steer.clone()));
    assert_eq!(f.live().last_turn, Some(turn(1, 2)));
    assert!(matches!(
        &f.live().turn,
        TurnState::Running { turn: t, cause, .. } if *t == turn(1, 2) && *cause == steer
    ));

    // The steered turn's streaming item stays open and keeps its turn.
    f.ev(text_delta(&first, " on it"));
    f.ev(completed(&first, main(), None, text("Working on it")));
    assert_eq!(f.view.get(&first).turn, Some(turn(1, 1)));

    // A late end of the superseded turn doesn't idle the new one.
    f.ev(turn_ended(1, 1, TurnOutcome::Completed {}));
    assert!(matches!(f.live().turn, TurnState::Running { turn: t, .. } if t == turn(1, 2)));
    // Nor can the old turn start again.
    f.ev(turn_started(1, 1, prompt()));
    assert_eq!(f.live().last_turn, Some(turn(1, 2)));

    f.ev(turn_ended(1, 2, TurnOutcome::Completed {}));
    assert_eq!(f.live().turn, TurnState::Idle {});
}

#[test]
fn a_refused_steer_ends_alone_and_the_superseded_turn_runs_on() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let first = ItemId::message_block(RunSeq(1), "m1", 0);
    f.ev(started(&first, ItemKind::AssistantText {}, main(), None));
    f.ev(turn_started(1, 2, TurnCause::Steer { action: None }));
    f.ev(text_delta(&first, "Working"));
    f.ev(turn_ended(
        1,
        2,
        TurnOutcome::Error {
            message: "no".into(),
        },
    ));
    // The turn the steer superseded runs on, with its item still open.
    assert!(matches!(&f.live().turn, TurnState::Running { turn: t, .. } if *t == turn(1, 1)));
    assert_eq!(f.live().last_turn, Some(turn(1, 2)));
    assert_eq!(f.live().last_turn_end, None);
    f.ev(text_delta(&first, " on"));
    f.ev(completed(&first, main(), None, text("Working on")));
    assert_eq!(f.view.get(&first).status, ItemStatus::Complete);

    f.ev(turn_ended(1, 1, TurnOutcome::Completed {}));
    assert_eq!(f.live().turn, TurnState::Idle {});
    assert_eq!(
        f.live().last_turn_end.as_ref().map(|e| e.turn),
        Some(turn(1, 1))
    );

    // An earlier steer refused while a later one waits leaves the first
    // turn's stream alone.
    f.ev(turn_started(1, 3, prompt()));
    let second = ItemId::message_block(RunSeq(1), "m2", 0);
    f.ev(started(&second, ItemKind::AssistantText {}, main(), None));
    f.ev(turn_started(1, 4, TurnCause::Steer { action: None }));
    f.ev(turn_started(1, 5, TurnCause::Steer { action: None }));
    f.ev(turn_ended(
        1,
        4,
        TurnOutcome::Error {
            message: "no".into(),
        },
    ));
    assert_eq!(f.view.get(&second).status, ItemStatus::Streaming);
    f.ev(turn_ended(1, 3, TurnOutcome::Completed {}));
    f.ev(turn_ended(1, 5, TurnOutcome::Completed {}));
    assert_eq!(f.live().turn, TurnState::Idle {});
    f.ev(turn_started(1, 6, prompt()));
    f.ev(turn_ended(1, 6, TurnOutcome::Completed {}));

    // A steer that ends with the run still ends the run once.
    f.ev(turn_started(1, 7, prompt()));
    f.ev(turn_started(1, 8, TurnCause::Steer { action: None }));
    f.ev(turn_ended(1, 7, TurnOutcome::Completed {}));
    f.ev(turn_ended(1, 8, TurnOutcome::Completed {}));
    assert_eq!(f.live().turn, TurnState::Idle {});
}

#[test]
fn compaction_adds_a_notice_and_keeps_earlier_items() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let msg = ItemId::message_block(RunSeq(1), "m1", 0);
    f.ev(completed(&msg, main(), None, text("before")));
    let changes = f.ev(CanonicalEvent::Compacted {
        pre_tokens: Some(150_000),
        post_tokens: Some(12_000),
    });
    let [ItemChange::Upsert { item, .. }] = changes.as_slice() else {
        panic!("expected one notice: {changes:?}");
    };
    assert_eq!(item.id.as_str(), "notice:1:out:300");
    assert_eq!(
        notices(&f.view),
        [Notice::Compacted {
            pre_tokens: Some(150_000),
            post_tokens: Some(12_000),
        }]
    );
    assert_eq!(f.view.get(&msg).body, text("before"));
    assert_eq!(f.view.in_order().len(), 2);
}

#[test]
fn retry_survives_a_refused_steer() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    f.ev(retry(Some(1)));
    f.ev(turn_started(1, 2, TurnCause::Steer { action: None }));
    f.ev(turn_ended(
        1,
        2,
        TurnOutcome::Error {
            message: "refused".into(),
        },
    ));
    assert!(f.live().provider_retry.is_some());
    f.ev(retry(Some(2)));
    f.ev(turn_ended(1, 1, TurnOutcome::Completed {}));
    assert!(matches!(
        notices(&f.view).as_slice(),
        [Notice::Error { .. }, Notice::ProviderRetry { .. }]
    ));
}

#[test]
fn retry_survives_late_card_updates_and_duplicate_messages() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let card = ItemId::tool(RunSeq(1), "agent");
    let named = |name: &str| {
        completed(
            &card,
            main(),
            None,
            ItemBody::Subagent {
                task: None,
                description: name.into(),
                prompt: "p".into(),
                result: None,
                ended_ms: None,
                agent: Default::default(),
            },
        )
    };
    f.ev(named("agent"));
    let id = ItemId::message_block(RunSeq(1), "done", 0);
    f.ev(completed(&id, main(), None, text("done")));
    let mut cleared = Vec::new();
    for event in [
        named("nickname"),
        started(&id, ItemKind::AssistantText {}, main(), None),
        completed(&id, main(), None, text("done")),
    ] {
        f.ev(retry(Some(1)));
        f.ev(event.clone());
        if f.live().provider_retry.is_none() {
            cleared.push(event);
        }
    }
    assert!(cleared.is_empty(), "{cleared:?}");
}

#[test]
fn retry_runs_survive_checkpoints_and_settle_once_on_resumed_output() {
    let msg = ItemId::message_block(RunSeq(1), "reply", 0);
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    for attempt in [Some(1), Some(2), Some(2), Some(1), None, None, Some(3)] {
        f.ev(retry(attempt));
        let wait = f.live().provider_retry.as_ref().unwrap();
        assert_eq!(wait.retry.attempt, attempt);
        assert_eq!(wait.at_ms, f.at_ms_of_last());
        assert!(f.state.at_watermark());
        f.state = f.view.restored(&f.state);
    }
    assert_eq!(notices(&f.view).len(), 5);
    f.ev(started(
        &msg,
        ItemKind::AssistantText {},
        ScopeId::Main {},
        None,
    ));
    assert!(f.live().provider_retry.is_none());
    f.ev(retry(Some(1)));
    f.ev(text_delta(&msg, "back"));
    assert!(f.live().provider_retry.is_none());
    f.ev(CanonicalEvent::ProviderRetry { retry: None });
    f.ev(turn_ended(1, 1, TurnOutcome::Completed {}));
    let attempts: Vec<_> = notices(&f.view)
        .into_iter()
        .map(|n| match n {
            Notice::ProviderRetry { retry } => retry.attempt,
            _ => panic!("unexpected notice {n:?}"),
        })
        .collect();
    assert_eq!(
        attempts,
        [Some(2), Some(2), Some(1), None, None, Some(3), Some(1)]
    );
}

fn retry(attempt: Option<u64>) -> CanonicalEvent {
    CanonicalEvent::ProviderRetry {
        retry: Some(crate::ProviderRetry {
            attempt,
            ..Default::default()
        }),
    }
}

#[test]
fn retry_wait_ends_on_explicit_end_interruption_failure_or_exit() {
    for end in [
        CanonicalEvent::ProviderRetry { retry: None },
        turn_ended(1, 1, TurnOutcome::Interrupted {}),
        turn_ended(
            1,
            1,
            TurnOutcome::Error {
                message: "failed".into(),
            },
        ),
        turn_ended(1, 1, TurnOutcome::Completed {}),
        run_ended(),
    ] {
        let mut f = Fold::new();
        f.ev(run_started(1));
        f.ev(turn_started(1, 1, prompt()));
        f.ev(retry(Some(1)));
        f.ev(CanonicalEvent::RateLimit {
            limit: RateLimitInfo {
                status: "rejected".into(),
                resets_at_ms: Some(50_000),
                windows: vec![],
            },
        });
        assert!(f.live().provider_retry.is_some());
        f.ev(end);
        assert!(f.live().provider_retry.is_none());
        assert!(matches!(
            notices(&f.view).first(),
            Some(Notice::ProviderRetry { .. })
        ));
        if matches!(f.live().run, RunState::Running { .. }) {
            assert!(f.live().rate_limit_rejection.is_some());
        }
    }
}

#[test]
fn a_compaction_is_one_notice_from_its_start_to_its_end() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let started = f.ev(CanonicalEvent::Compacting {});
    let [ItemChange::Upsert { item, .. }] = started.as_slice() else {
        panic!("expected one notice: {started:?}");
    };
    let id = item.id.clone();
    assert_eq!(item.status, ItemStatus::Streaming);
    assert_eq!(item.turn, Some(turn(1, 1)));
    // Reported again while it runs, it is the same compaction.
    assert!(f.ev(CanonicalEvent::Compacting {}).is_empty());
    f.ev(CanonicalEvent::Compacted {
        pre_tokens: Some(150_000),
        post_tokens: Some(12_000),
    });
    let item = f.view.get(&id);
    assert_eq!(item.status, ItemStatus::Complete);
    assert_eq!(
        notices(&f.view),
        [Notice::Compacted {
            pre_tokens: Some(150_000),
            post_tokens: Some(12_000),
        }]
    );
    // A failure replaces the one under way the same way.
    f.ev(CanonicalEvent::Compacting {});
    f.ev(CanonicalEvent::CompactFailed {
        message: Some("Not enough messages to compact.".into()),
    });
    assert_eq!(
        notices(&f.view)[1],
        Notice::CompactFailed {
            message: Some("Not enough messages to compact.".into()),
        }
    );
    assert_eq!(
        f.live().context.clone().unwrap_or_default().tokens,
        Some(12_000)
    );
}

#[test]
fn a_compaction_its_turn_cuts_short_is_interrupted() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    f.ev(CanonicalEvent::Compacting {});
    f.ev(turn_ended(1, 1, TurnOutcome::Interrupted {}));
    let compaction = f.view.in_order().into_iter().find(|i| {
        matches!(
            i.body,
            ItemBody::Notice {
                notice: Notice::Compacting {}
            }
        )
    });
    assert_eq!(compaction.unwrap().status, ItemStatus::Interrupted);
}

#[test]
fn a_context_reset_is_a_notice_and_forgets_the_contexts_size() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(CanonicalEvent::Context {
        model: Some("opus".into()),
        tokens: Some(120_000),
        window: Some(200_000),
    });
    f.ev(CanonicalEvent::ContextSplit {
        tokens: 120_000,
        system: 12_000,
        window: None,
        compacts_at: Some(167_000),
    });
    f.ev(turn_started(1, 1, prompt()));
    f.ev(CanonicalEvent::ContextReset {
        cause: crate::ResetCause::Clear,
    });
    assert_eq!(
        notices(&f.view),
        [Notice::ContextReset {
            cause: crate::ResetCause::Clear
        }]
    );
    let c = f.live().context.clone().unwrap();
    assert_eq!(
        (c.tokens, c.system, c.window, c.compacts_at),
        (None, None, Some(200_000), Some(167_000))
    );
}

#[test]
fn context_follows_calls_compactions_and_the_model() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    let context = |model: Option<&str>, tokens, window| CanonicalEvent::Context {
        model: model.map(str::to_owned),
        tokens,
        window,
    };
    let seen = |f: &Fold| {
        let live = f.live();
        let c = live.context.clone().unwrap_or_default();
        (live.model.clone(), c.tokens, c.window)
    };
    f.ev(context(Some("opus"), None, None));
    f.ev(context(None, Some(30_000), None));
    f.ev(context(None, None, Some(200_000)));
    assert_eq!(seen(&f), (Some("opus".into()), Some(30_000), Some(200_000)));
    // The same model again keeps its window.
    f.ev(context(Some("opus"), None, None));
    assert_eq!(seen(&f).2, Some(200_000));
    f.ev(CanonicalEvent::Compacted {
        pre_tokens: Some(30_000),
        post_tokens: Some(4_000),
    });
    assert_eq!(seen(&f).1, Some(4_000));
    f.ev(CanonicalEvent::Compacted {
        pre_tokens: None,
        post_tokens: None,
    });
    assert_eq!(seen(&f).1, None);
    // Another model's window is unknown until it's reported; a new run
    // keeps what the last one left.
    f.ev(context(None, Some(5_000), None));
    f.ev(run_ended());
    f.ev_in(2, run_started(2));
    f.ev_in(2, context(Some("sonnet"), None, None));
    assert_eq!(seen(&f), (Some("sonnet".into()), Some(5_000), None));
}

#[test]
fn a_context_split_stands_until_another_model() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(CanonicalEvent::Context {
        model: Some("opus".into()),
        tokens: Some(30_000),
        window: Some(200_000),
    });
    f.ev(CanonicalEvent::ContextSplit {
        tokens: 31_000,
        system: 12_000,
        window: None,
        compacts_at: Some(167_000),
    });
    let seen = |f: &Fold| {
        let c = f.live().context.clone().unwrap_or_default();
        (c.tokens, c.window, c.system, c.compacts_at)
    };
    assert_eq!(
        seen(&f),
        (Some(31_000), Some(200_000), Some(12_000), Some(167_000))
    );
    // A later call moves the size; the split's system part still holds.
    f.ev(CanonicalEvent::Context {
        model: Some("opus".into()),
        tokens: Some(40_000),
        window: None,
    });
    assert_eq!(seen(&f).2, Some(12_000));
    f.ev(CanonicalEvent::Context {
        model: Some("sonnet".into()),
        tokens: None,
        window: None,
    });
    assert_eq!(seen(&f), (Some(40_000), None, None, None));
}

#[test]
fn a_context_split_late_for_its_turn_or_before_a_compaction_is_dropped() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    let split = |tokens| CanonicalEvent::ContextSplit {
        tokens,
        system: 12_000,
        window: Some(200_000),
        compacts_at: Some(167_000),
    };
    let seen = |f: &Fold| {
        let c = f.live().context.clone().unwrap_or_default();
        (c.tokens, c.system)
    };
    // Answered after the next turn began, it measured the turn before.
    f.ev(turn_started(1, 1, prompt()));
    f.ev(CanonicalEvent::Context {
        model: None,
        tokens: Some(50_000),
        window: None,
    });
    f.ev(split(30_000));
    assert_eq!(seen(&f), (Some(50_000), None));
    f.ev(turn_ended(1, 1, TurnOutcome::Completed {}));
    f.ev(split(50_000));
    assert_eq!(seen(&f), (Some(50_000), Some(12_000)));
    // A compaction's total isn't the split's.
    f.ev(CanonicalEvent::Compacted {
        pre_tokens: Some(50_000),
        post_tokens: Some(4_000),
    });
    assert_eq!(seen(&f), (Some(4_000), None));
}

#[test]
fn streaming_tool_call_has_its_name_and_input_so_far() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let tool = ItemId::tool(RunSeq(1), "toolu_1");
    let first = f.ev(started(
        &tool,
        ItemKind::ToolCall {
            tool: ToolKind::Bash,
            name: "Bash".to_owned(),
        },
        main(),
        None,
    ));
    let [ItemChange::Upsert { item, .. }] = first.as_slice() else {
        panic!("{first:?}");
    };
    let ItemBody::ToolCall { name, input, .. } = &item.body else {
        panic!("{item:?}");
    };
    assert_eq!((name.as_str(), input), ("Bash", &serde_json::Value::Null));
    let mut input_after = |partial_json: &str| {
        let changes = f.ev(CanonicalEvent::ItemDelta {
            id: tool.clone(),
            delta: Delta::ToolInput {
                partial_json: partial_json.into(),
            },
        });
        match changes.as_slice() {
            [] => None,
            [ItemChange::Upsert { item, .. }] => match &item.body {
                ItemBody::ToolCall { input, .. } => {
                    assert_eq!(item.status, ItemStatus::Streaming);
                    Some(input.clone())
                }
                body => panic!("{body:?}"),
            },
            changes => panic!("{changes:?}"),
        }
    };
    assert_eq!(input_after(r#"{"comm"#), Some(serde_json::json!({})));
    assert_eq!(input_after(r#"and": "#), None);
    assert_eq!(
        input_after(r#""cat <<EOF\nab"#),
        Some(serde_json::json!({"command": "cat <<EOF\nab"}))
    );
    assert_eq!(
        input_after(r#"c\nEOF", "desc"#),
        Some(serde_json::json!({"command": "cat <<EOF\nabc\nEOF"}))
    );
    let done = f.ev(completed(&tool, main(), None, bash("ls")));
    let [ItemChange::Upsert { item, .. }] = done.as_slice() else {
        panic!("{done:?}");
    };
    assert_eq!(item.body, bash("ls"));
}

#[test]
fn tool_call_is_upserted_by_its_result() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let tool = ItemId::tool(RunSeq(1), "toolu_1");
    f.ev(started(
        &tool,
        ItemKind::ToolCall {
            tool: ToolKind::Bash,
            name: "Bash".to_owned(),
        },
        main(),
        None,
    ));
    f.ev(CanonicalEvent::ItemDelta {
        id: tool.clone(),
        delta: Delta::ToolInput {
            partial_json: r#"{"comm"#.into(),
        },
    });
    let first = f.ev(completed(&tool, main(), None, bash("ls")));
    let [ItemChange::Upsert { seq, item }] = first.as_slice() else {
        panic!("{first:?}");
    };
    assert_eq!(item.status, ItemStatus::Complete);
    assert_eq!(result_of(item), None);
    // The completed call is committable and awaits its result across the
    // watermark.
    assert!(f.state.at_watermark());

    let second = f.ev(CanonicalEvent::ItemResult {
        id: tool.clone(),
        result: ok("a.txt"),
    });
    let [ItemChange::Upsert { seq: seq2, item }] = second.as_slice() else {
        panic!("{second:?}");
    };
    assert_eq!(seq, seq2);
    assert_eq!(result_of(item), Some(&ok("a.txt")));
    assert_eq!(f.view.in_order().len(), 1);

    // A repeated result changes nothing.
    assert!(
        f.ev(CanonicalEvent::ItemResult {
            id: tool,
            result: ok("b.txt"),
        })
        .is_empty()
    );
}

fn progress(id: &ItemId, tail: &str) -> CanonicalEvent {
    CanonicalEvent::ToolProgress {
        id: id.clone(),
        tail: tail.into(),
    }
}

fn live_tail_of(item: &Item) -> Option<&str> {
    match &item.body {
        ItemBody::ToolCall { live_tail, .. } => live_tail.as_deref(),
        _ => None,
    }
}

fn ended_ms_of(item: &Item) -> Option<i64> {
    match &item.body {
        ItemBody::ToolCall { ended_ms, .. } | ItemBody::Subagent { ended_ms, .. } => *ended_ms,
        _ => None,
    }
}

#[test]
fn a_running_call_shows_its_output_until_its_result_replaces_it() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let tool = ItemId::tool(RunSeq(1), "call_1");
    f.ev(completed(&tool, main(), None, bash("cargo build")));
    let first = f.ev(progress(&tool, "Compiling a\n"));
    let [ItemChange::Upsert { item, .. }] = first.as_slice() else {
        panic!("{first:?}");
    };
    assert_eq!(live_tail_of(item), Some("Compiling a\n"));
    assert_eq!(result_of(item), None);
    assert_eq!(ended_ms_of(item), None);
    // Still open and committable while it runs.
    assert!(f.state.at_watermark());
    assert_eq!(f.state.open_items().count(), 1);
    // The same output again changes nothing.
    assert!(f.ev(progress(&tool, "Compiling a\n")).is_empty());
    f.ev(progress(&tool, "Compiling a\nCompiling b\n"));
    // A provider's revised input keeps the output.
    f.ev(completed(&tool, main(), None, bash("cargo build -q")));
    assert_eq!(
        live_tail_of(f.view.get(&tool)),
        Some("Compiling a\nCompiling b\n")
    );

    f.ev(CanonicalEvent::ItemResult {
        id: tool.clone(),
        result: ok("Finished"),
    });
    let done = f.view.get(&tool);
    assert_eq!(result_of(done), Some(&ok("Finished")));
    assert_eq!(live_tail_of(done), None);
    assert_eq!(ended_ms_of(done), Some(f.at_ms_of_last()));
    assert_eq!(f.state.open_items().count(), 0);
    // Output after the result is too late.
    assert!(f.ev(progress(&tool, "late\n")).is_empty());
}

#[test]
fn a_call_cut_short_keeps_what_it_printed() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let by_result = ItemId::tool(RunSeq(1), "call_1");
    let by_run_end = ItemId::tool(RunSeq(1), "call_2");
    let printed = ItemId::tool(RunSeq(1), "call_3");
    for id in [&by_result, &by_run_end, &printed] {
        f.ev(completed(id, main(), None, bash("npm run dev")));
        f.ev(progress(id, "waiting\n"));
    }
    let cut = |preview: &str| ToolResult {
        outcome: ToolOutcome::Interrupted,
        ..ok(preview)
    };
    f.ev(CanonicalEvent::ItemResult {
        id: by_result.clone(),
        result: cut(""),
    });
    // A result with output of its own keeps it.
    f.ev(CanonicalEvent::ItemResult {
        id: printed.clone(),
        result: cut("waiting\nready\n"),
    });
    f.ev(run_ended());
    let end = f.at_ms_of_last();
    assert_eq!(result_of(f.view.get(&by_result)), Some(&cut("waiting\n")));
    assert_eq!(
        result_of(f.view.get(&printed)),
        Some(&cut("waiting\nready\n"))
    );
    let item = f.view.get(&by_run_end);
    assert_eq!(result_of(item), Some(&cut("waiting\n")));
    assert_eq!(live_tail_of(item), None);
    assert_eq!(ended_ms_of(item), Some(end));
}

/// The note of a move, between two runs or before the first, is known
/// after a restart as what the runs brought is: it isn't added again.
#[test]
fn a_note_between_runs_is_added_once_across_checkpoints() {
    let note = |n: u32| Item {
        id: ItemId::moved(format!("01ARZ3NDEKRSV4RRFFQ69G5FA{n}").parse().unwrap()),
        scope: main(),
        parent: None,
        turn: None,
        status: ItemStatus::Complete,
        at_ms: 1_000,
        body: ItemBody::Notice {
            notice: Notice::Moved {
                from: "a".into(),
                to: "b".into(),
                path: "/b".into(),
                changes: 0,
            },
        },
    };
    let mut f = Fold::new();
    for run in 1..=3 {
        let changes = f.state.insert(note(run));
        assert_eq!(changes.len(), 1);
        f.view.view(&changes);
        let restored = f.view.restored(&f.state);
        assert_eq!(restored, f.state);
        f.state = restored;
        assert_eq!(f.state.insert(note(run)), []);
        f.ev(run_started(run));
        f.ev(turn_started(run, 1, prompt()));
        let id = ItemId::user(&format!("u{run}"));
        f.ev(completed(&id, main(), None, user("go")));
        f.ev(run_ended());
    }
    let rows = f.view.in_order().into_iter().map(|i| i.id.clone());
    let ids = rows.filter(|id| {
        ["moved:", "user:"]
            .iter()
            .any(|p| id.as_str().starts_with(p))
    });
    let expected = (1..=3).flat_map(|n| [note(n).id, ItemId::user(&format!("u{n}"))]);
    assert_eq!(ids.collect::<Vec<_>>(), expected.collect::<Vec<_>>());
}

#[test]
fn late_completions_preserve_interrupted_rows_after_a_checkpoint() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let id = ItemId::tool(RunSeq(1), "call_1");
    f.ev(completed(&id, main(), None, bash("ls")));
    f.ev(CanonicalEvent::ItemResult {
        id: id.clone(),
        result: ToolResult {
            outcome: ToolOutcome::Interrupted,
            ..ok("partial")
        },
    });
    let msg = ItemId::message_block(RunSeq(1), "m1", 0);
    f.ev(started(&msg, ItemKind::AssistantText {}, main(), None));
    f.ev(text_delta(&msg, "Let me"));
    f.ev(turn_ended(1, 1, TurnOutcome::Interrupted {}));
    let mut tool = f.view.get(&id).clone();
    set_result(&mut tool, ok("partial"));
    let mut message = f.view.get(&msg).clone();
    message.status = ItemStatus::Complete;
    message.body = text("Let me check");
    f.state = f.view.restored(&f.state);
    f.ev(turn_started(1, 2, prompt()));

    for expected in [tool, message] {
        let mut item = expected.clone();
        item.turn = Some(turn(1, 1));
        item.at_ms = 999;
        if item.id == id {
            set_result(&mut item, ok(""));
        }
        let late = CanonicalEvent::ItemCompleted { item };
        f.ev(late.clone());
        assert_eq!(f.view.get(&expected.id), &expected);
        assert!(f.ev(late).is_empty());
    }
}

#[test]
fn a_tool_call_awaiting_its_result_takes_a_revised_input() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let tool = ItemId::tool(RunSeq(1), "call_1");
    let first = f.ev(completed(&tool, main(), None, bash("ls")));
    let [ItemChange::Upsert { seq, .. }] = first.as_slice() else {
        panic!("{first:?}");
    };
    // The same input again changes nothing.
    assert!(f.ev(completed(&tool, main(), None, bash("ls"))).is_empty());
    let revised = f.ev(completed(&tool, main(), None, bash("ls -la")));
    let [ItemChange::Upsert { seq: seq2, item }] = revised.as_slice() else {
        panic!("{revised:?}");
    };
    assert_eq!(seq, seq2);
    assert_eq!(item.body, bash("ls -la"));
    // So is a revised kind.
    let other = ItemBody::ToolCall {
        tool: ToolKind::Other,
        name: "Bash".into(),
        input: json!({"command": "ls -la"}),
        result: None,
        ended_ms: None,
        live_tail: None,
        waited_ms: 0,
    };
    let revised = f.ev(completed(&tool, main(), None, other.clone()));
    assert!(matches!(&revised[..], [ItemChange::Upsert { item, .. }] if item.body == other));
    f.ev(CanonicalEvent::ItemResult {
        id: tool.clone(),
        result: ok("a.txt"),
    });
    // Once it has its result, the call is closed.
    assert!(f.ev(completed(&tool, main(), None, bash("pwd"))).is_empty());

    let sub = ItemId::tool(RunSeq(1), "call_2");
    let subagent = |prompt: &str| ItemBody::Subagent {
        task: None,
        description: "explore".into(),
        prompt: prompt.into(),
        result: None,
        ended_ms: None,
        agent: Default::default(),
    };
    f.ev(completed(&sub, main(), None, subagent("")));
    let revised = f.ev(completed(&sub, main(), None, subagent("look around")));
    assert!(
        matches!(&revised[..], [ItemChange::Upsert { item, .. }] if item.body == subagent("look around"))
    );
}

#[test]
fn subagent_items_are_scoped_under_it() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let sub = ItemId::tool(RunSeq(1), "toolu_task");
    let task = TaskId("a1".into());
    let agent = ScopeId::Agent { task: task.clone() };
    f.ev(completed(
        &sub,
        main(),
        None,
        ItemBody::Subagent {
            task: None,
            description: "explore".into(),
            prompt: "look around".into(),
            result: None,
            ended_ms: None,
            agent: Default::default(),
        },
    ));
    f.ev(CanonicalEvent::TaskUpdated {
        task: TaskState {
            item: Some(sub.clone()),
            ..TaskState::started(task.clone(), TaskKind::Subagent, "explore")
        },
    });
    assert!(matches!(
        &f.view.get(&sub).body,
        ItemBody::Subagent { task: Some(t), .. } if *t == task
    ));

    let child_tool = ItemId::tool(RunSeq(1), "toolu_child");
    f.ev(completed(
        &child_tool,
        agent.clone(),
        Some(sub.clone()),
        bash("ls"),
    ));
    f.ev(CanonicalEvent::ItemResult {
        id: child_tool.clone(),
        result: ok("x"),
    });
    let child_text = ItemId::message_block(RunSeq(1), "m_child", 0);
    f.ev(started(
        &child_text,
        ItemKind::AssistantText {},
        agent.clone(),
        Some(sub.clone()),
    ));
    f.ev(text_delta(&child_text, "half"));

    let child = f.view.get(&child_tool);
    assert_eq!(child.scope, agent);
    assert_eq!(child.parent.as_ref(), Some(&sub));

    // The task ends; its unfinished stream is closed.
    f.ev(CanonicalEvent::TaskUpdated {
        task: TaskState {
            status: TaskStatus::Completed,
            item: Some(sub.clone()),
            ..TaskState::started(task.clone(), TaskKind::Subagent, "explore")
        },
    });
    assert_eq!(f.view.get(&child_text).status, ItemStatus::Interrupted);
    f.ev(CanonicalEvent::ItemResult {
        id: sub.clone(),
        result: ok("found it"),
    });
    assert_eq!(result_of(f.view.get(&sub)), Some(&ok("found it")));
    assert_eq!(f.live().tasks.len(), 1);
    assert_eq!(f.live().tasks[0].status, TaskStatus::Completed);
}

#[test]
fn background_task_outlives_its_turn() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let sub = ItemId::tool(RunSeq(1), "toolu_bg");
    let task = TaskId("bg1".into());
    let agent = ScopeId::Agent { task: task.clone() };
    let body = ItemBody::Subagent {
        task: None,
        description: "long job".into(),
        prompt: "go".into(),
        result: None,
        ended_ms: None,
        agent: Default::default(),
    };
    f.ev(completed(&sub, main(), None, body));
    let running = TaskState {
        item: Some(sub.clone()),
        ..TaskState::started(task.clone(), TaskKind::Subagent, "long job")
    };
    f.ev(CanonicalEvent::TaskUpdated {
        task: running.clone(),
    });
    let child = ItemId::message_block(RunSeq(1), "m_bg", 0);
    f.ev(started(
        &child,
        ItemKind::AssistantText {},
        agent.clone(),
        Some(sub.clone()),
    ));
    f.ev(text_delta(&child, "still "));
    f.ev(turn_ended(1, 1, TurnOutcome::Completed {}));

    // The turn is over, but the task, its stream and its result are not.
    assert_eq!(f.live().turn, TurnState::Idle {});
    assert_eq!(f.live().tasks[0].status, TaskStatus::Running);
    assert_eq!(f.view.get(&child).status, ItemStatus::Streaming);
    assert_eq!(result_of(f.view.get(&sub)), None);

    f.ev(text_delta(&child, "going"));
    f.ev(completed(
        &child,
        agent,
        Some(sub.clone()),
        text("still going"),
    ));
    // A checkpoint here carries the subagent awaiting its result.
    assert!(f.state.at_watermark());
    let restored = f.view.restored(&f.state);
    assert_eq!(restored, f.state);
    f.state = restored;

    f.ev(CanonicalEvent::TaskUpdated {
        task: TaskState {
            started_ms: None,
            backgrounded: false,
            status: TaskStatus::Completed,
            ..running
        },
    });
    f.ev(turn_started(1, 2, TurnCause::Task { task }));
    f.ev(CanonicalEvent::ItemResult {
        id: sub.clone(),
        result: ok("done"),
    });
    let item = f.view.get(&sub);
    assert_eq!(result_of(item), Some(&ok("done")));
    assert_eq!(item.turn, Some(turn(1, 1)));
    assert_eq!(f.live().tasks[0].status, TaskStatus::Completed);
}

#[test]
fn run_end_expires_requests_and_interrupts_what_is_open() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let tool = ItemId::tool(RunSeq(1), "toolu_1");
    f.ev(completed(&tool, main(), None, bash("make")));
    let req = request(1, "perm-1");
    f.ev(CanonicalEvent::RequestOpened {
        id: req.clone(),
        req: approval(),
    });
    assert_eq!(f.live().open_requests.len(), 1);
    assert_eq!(f.live().open_requests[0].opened_ms, 1_300);
    let msg = ItemId::message_block(RunSeq(1), "m1", 0);
    f.ev(started(&msg, ItemKind::AssistantText {}, main(), None));
    f.ev(CanonicalEvent::TaskUpdated {
        task: TaskState::started(TaskId("b1".into()), TaskKind::Bash, "server"),
    });
    let outcome = RunOutcome::Exited {
        status: Some(0),
        signal: None,
    };
    f.ev(run_ended());

    let live = f.live();
    assert_eq!(
        live.run,
        RunState::Ended {
            run: RunSeq(1),
            outcome: outcome.clone(),
            at_ms: f.at_ms_of_last(),
            cut_turn: Some(turn(1, 1)),
            cut_tasks: true,
        }
    );
    assert!(live.open_requests.is_empty());
    assert_eq!(live.turn, TurnState::Idle {});
    assert_eq!(live.tasks[0].status, TaskStatus::Stopped);
    assert_eq!(
        result_of(f.view.get(&tool)).map(|r| r.outcome),
        Some(ToolOutcome::Interrupted)
    );
    assert_eq!(f.view.get(&msg).status, ItemStatus::Interrupted);
    assert!(matches!(
        &f.view.get(&ItemId::request(&req)).body,
        ItemBody::Request {
            resolution: Some(Resolution::Expired {}),
            ..
        }
    ));
    assert_eq!(notices(&f.view), [Notice::RunEnded { outcome }]);
    assert!(f.state.open.is_empty());
}

#[test]
fn replaying_a_closed_run_never_reopens_a_request() {
    let req = request(1, "perm-1");
    let run1 = vec![
        run_started(1),
        turn_started(1, 1, prompt()),
        CanonicalEvent::RequestOpened {
            id: req.clone(),
            req: approval(),
        },
        turn_ended(1, 1, TurnOutcome::Completed {}),
        run_ended(),
    ];
    let expired = |f: &Fold| {
        assert!(f.live().open_requests.is_empty());
        assert!(matches!(
            &f.view.get(&ItemId::request(&req)).body,
            ItemBody::Request {
                resolution: Some(Resolution::Expired {}),
                ..
            }
        ));
    };

    let mut f = Fold::new();
    for e in run1.clone() {
        f.ev(e);
    }
    expired(&f);
    let after_run1 = f.state.clone();

    // The ended run's evidence again, as after a restart.
    for e in run1.clone() {
        assert!(f.ev(e).is_empty());
    }
    assert_eq!(f.state, after_run1);
    expired(&f);

    // And again while a later run is running, as evidence of either run.
    f.ev(run_started(2));
    for e in run1 {
        assert!(f.ev_in(1, e.clone()).is_empty());
        if !matches!(e, CanonicalEvent::RunEnded { .. }) {
            assert!(f.ev(e).is_empty());
        }
    }
    expired(&f);
    assert_eq!(f.live().run, RunState::Running { run: RunSeq(2) });

    // Within a run, a resolved request can't open again either.
    let req2 = request(2, "perm-2");
    let open = CanonicalEvent::RequestOpened {
        id: req2.clone(),
        req: approval(),
    };
    f.ev(open.clone());
    assert_eq!(f.live().open_requests.len(), 1);
    f.ev(CanonicalEvent::RequestResolved {
        id: req2.clone(),
        how: Resolution::Approved {
            action: None,
            always: false,
            rules: Vec::new(),
            mode: None,
        },
    });
    assert!(f.ev(open).is_empty());
    assert!(f.live().open_requests.is_empty());
    assert!(matches!(
        &f.view.get(&ItemId::request(&req2)).body,
        ItemBody::Request {
            resolution: Some(Resolution::Approved { .. }),
            ..
        }
    ));
}

#[test]
fn the_wait_for_approval_is_no_part_of_how_long_a_call_ran() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let tool = ItemId::tool(RunSeq(1), "toolu_1");
    let kind = ItemKind::ToolCall {
        tool: ToolKind::Bash,
        name: "Bash".to_owned(),
    };
    f.ev(started(&tool, kind, main(), None));
    let began = f.at_ms_of_last();
    let mut waited = 0;
    // A sandboxed command may ask again while it runs.
    for ask in ["perm-1", "perm-2"] {
        let asked = request(1, ask);
        let mut req = approval();
        if let Request::Approval { item, .. } = &mut req {
            *item = Some(tool.clone());
        }
        f.ev(CanonicalEvent::RequestOpened {
            id: asked.clone(),
            req,
        });
        let opened = f.at_ms_of_last();
        assert!(f.live().asks_to_run(&tool));
        let how = Resolution::Approved {
            action: None,
            always: false,
            rules: Vec::new(),
            mode: None,
        };
        f.ev(CanonicalEvent::RequestResolved { id: asked, how });
        waited += f.at_ms_of_last() - opened;
        let call = f.view.get(&tool);
        assert!(waited > 0 && !f.live().asks_to_run(&tool));
        assert_eq!((call.at_ms, call.ran_from_ms()), (began, began + waited));
    }
}

#[test]
fn a_call_queued_behind_an_approval_waited_since_it_began() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let calls = ["toolu_1", "toolu_2"].map(|id| ItemId::tool(RunSeq(1), id));
    let began = calls.clone().map(|call| {
        let kind = ItemKind::ToolCall {
            tool: ToolKind::Bash,
            name: "Bash".to_owned(),
        };
        f.ev(started(&call, kind, main(), None));
        f.at_ms_of_last()
    });
    for (ask, call) in ["perm-1", "perm-2"].into_iter().zip(&calls) {
        let asked = request(1, ask);
        let mut req = approval();
        if let Request::Approval { item, .. } = &mut req {
            *item = Some(call.clone());
        }
        f.ev(CanonicalEvent::RequestOpened {
            id: asked.clone(),
            req,
        });
        let how = Resolution::Approved {
            action: None,
            always: false,
            rules: Vec::new(),
            mode: None,
        };
        f.ev(CanonicalEvent::RequestResolved { id: asked, how });
    }
    let second = f.view.get(&calls[1]);
    assert_eq!(second.at_ms, began[1]);
    assert_eq!(second.ran_from_ms(), f.at_ms_of_last());
}

#[test]
fn a_run_without_a_recorded_end_closes_when_the_next_starts() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let req = request(1, "perm-1");
    f.ev(CanonicalEvent::RequestOpened {
        id: req.clone(),
        req: approval(),
    });
    f.ev(CanonicalEvent::RunStarted {
        run: RunSeq(2),
        provider_session: None,
    });
    assert_eq!(f.live().run, RunState::Running { run: RunSeq(2) });
    assert_eq!(f.live().provider_session.as_deref(), Some("ps-1"));
    assert!(f.live().open_requests.is_empty());
    assert!(matches!(
        &f.view.get(&ItemId::request(&req)).body,
        ItemBody::Request {
            resolution: Some(Resolution::Expired {}),
            ..
        }
    ));
    assert!(notices(&f.view).is_empty());

    // The same run reported again fills in its provider session.
    f.ev(run_started(2));
    assert_eq!(f.live().provider_session.as_deref(), Some("ps-2"));
}

#[test]
fn events_outside_a_run_are_ignored_except_late_raw() {
    let raw = |json: String| {
        crate::event::RawJson(serde_json::value::RawValue::from_string(json).unwrap())
    };
    let mut f = Fold::new();
    assert!(f.ev(turn_started(1, 1, prompt())).is_empty());
    assert!(
        f.ev(CanonicalEvent::RequestOpened {
            id: request(1, "x"),
            req: approval(),
        })
        .is_empty()
    );
    assert!(
        f.ev(CanonicalEvent::Raw {
            at: evidence(1, 1).pos,
            json: raw("{}".into()),
        })
        .is_empty()
    );
    assert_eq!(f.state, State::default());

    // A start carried by another run's evidence is ignored too.
    assert!(f.ev_in(2, run_started(1)).is_empty());
    assert_eq!(f.state, State::default());

    f.ev(run_started(1));
    let sub = ItemId::tool(RunSeq(1), "toolu_task");
    let task = TaskId("a1".into());
    f.ev(CanonicalEvent::TaskUpdated {
        task: TaskState {
            item: Some(sub.clone()),
            ..TaskState::started(task.clone(), TaskKind::Subagent, "explore")
        },
    });
    f.ev(run_ended());

    // Frames after the run's end are still shown.
    let long = format!(r#"{{"type":"mystery","pad":"{}"}}"#, "é".repeat(2000));
    let at = evidence(1, 5).pos;
    let changes = f.ev(CanonicalEvent::Raw {
        at: at.clone(),
        json: raw(long),
    });
    let [ItemChange::Upsert { item, .. }] = changes.as_slice() else {
        panic!("{changes:?}");
    };
    assert_eq!(item.scope, main());
    let ItemBody::Raw { at: got, preview } = &item.body else {
        panic!("{item:?}");
    };
    assert_eq!(got, &at);
    assert!(preview.len() <= RAW_PREVIEW_BYTES && preview.starts_with(r#"{"type":"mystery""#));

    // A subagent transcript's frame goes under the subagent.
    let side = SpoolPos {
        file: SpoolFile::Sidecar { task: task.clone() },
        ..at
    };
    let changes = f.ev(CanonicalEvent::Raw {
        at: side,
        json: raw("{}".into()),
    });
    let [ItemChange::Upsert { item, .. }] = changes.as_slice() else {
        panic!("{changes:?}");
    };
    assert_eq!(item.scope, ScopeId::Agent { task });
    assert_eq!(item.parent, Some(sub));
}

#[test]
fn completion_keeps_what_the_reducer_already_knows() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let sub = ItemId::tool(RunSeq(1), "toolu_task");
    let task = TaskId("a1".into());
    f.ev(started(&sub, ItemKind::Subagent {}, main(), None));
    let started_ms = f.view.get(&sub).at_ms;
    // The task and the result arrive before the call's final frame.
    f.ev(CanonicalEvent::TaskUpdated {
        task: TaskState {
            item: Some(sub.clone()),
            ..TaskState::started(task.clone(), TaskKind::Subagent, "explore")
        },
    });
    f.ev(CanonicalEvent::ItemResult {
        id: sub.clone(),
        result: ok("early"),
    });
    f.ev(completed(
        &sub,
        main(),
        None,
        ItemBody::Subagent {
            task: None,
            description: "explore".into(),
            prompt: "look".into(),
            result: None,
            ended_ms: None,
            agent: Default::default(),
        },
    ));
    let item = f.view.get(&sub);
    assert_eq!(item.at_ms, started_ms);
    assert_eq!(item.status, ItemStatus::Complete);
    assert!(matches!(
        &item.body,
        ItemBody::Subagent { task: Some(t), result: Some(r), prompt, .. }
            if *t == task && *r == ok("early") && prompt == "look"
    ));
    // Its task runs on past the result, as a background subagent's does,
    // so it waits for the task's end.
    assert_eq!(f.state.open.len(), 1);
    assert!(matches!(
        f.view.get(&sub).body,
        ItemBody::Subagent { ended_ms: None, .. }
    ));

    // A later update without the item keeps the task's link, and ends the
    // subagent then.
    f.ev(CanonicalEvent::TaskUpdated {
        task: TaskState {
            status: TaskStatus::Completed,
            ..TaskState::started(task, TaskKind::Subagent, "explore")
        },
    });
    assert_eq!(f.live().tasks[0].item, Some(sub.clone()));
    assert!(f.state.open.is_empty());
    let ended = f.view.get(&sub);
    assert!(matches!(
        ended.body,
        ItemBody::Subagent { ended_ms: Some(end), result: Some(ref r), .. }
            if end > ended.at_ms && *r == ok("early")
    ));

    // A completion can't stand in for a request.
    let req = request(1, "p");
    f.ev(completed(
        &ItemId::request(&req),
        main(),
        None,
        ItemBody::Request {
            id: req,
            req: approval(),
            resolution: None,
        },
    ));
    assert!(f.state.open.is_empty());
    assert_eq!(f.view.in_order().len(), 1);
}

/// A subagent's end time is its result's evidence time, or its task's end
/// when the task outlives the result, or its run's end when that comes
/// first; it stays unset while the subagent runs.
#[test]
fn a_subagent_ends_when_its_work_does() {
    fn subagent(f: &mut Fold, id: &ItemId, task: Option<&TaskId>) {
        f.ev(started(id, ItemKind::Subagent {}, main(), None));
        f.ev(completed(
            id,
            main(),
            None,
            ItemBody::Subagent {
                task: None,
                description: "look".into(),
                prompt: "p".into(),
                result: None,
                ended_ms: None,
                agent: Default::default(),
            },
        ));
        if let Some(task) = task {
            f.ev(task_update(task, id, TaskStatus::Running));
        }
    }
    fn task_update(task: &TaskId, item: &ItemId, status: TaskStatus) -> CanonicalEvent {
        CanonicalEvent::TaskUpdated {
            task: TaskState {
                status,
                item: Some(item.clone()),
                ..TaskState::started(task.clone(), TaskKind::Subagent, "look")
            },
        }
    }
    fn ended(f: &Fold, id: &ItemId) -> Option<i64> {
        match f.view.get(id).body {
            ItemBody::Subagent { ended_ms, .. } => ended_ms,
            _ => unreachable!(),
        }
    }
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));

    // In the foreground: its task ends with it, just before its result.
    let fore = ItemId::tool(RunSeq(1), "toolu_fore");
    let fore_task = TaskId("t1".into());
    subagent(&mut f, &fore, Some(&fore_task));
    assert_eq!(ended(&f, &fore), None);
    f.ev(task_update(&fore_task, &fore, TaskStatus::Completed));
    assert_eq!(ended(&f, &fore), None, "its result is still to come");
    let at = f.offset;
    f.ev(CanonicalEvent::ItemResult {
        id: fore.clone(),
        result: ok("found it"),
    });
    assert_eq!(ended(&f, &fore), Some(1_000 + at as i64));

    // With no task, its result ends it.
    let plain = ItemId::tool(RunSeq(1), "toolu_plain");
    subagent(&mut f, &plain, None);
    let at = f.offset;
    f.ev(CanonicalEvent::ItemResult {
        id: plain.clone(),
        result: ok("done"),
    });
    assert_eq!(ended(&f, &plain), Some(1_000 + at as i64));

    // In the background: its result says it started; the run ends first.
    let back = ItemId::tool(RunSeq(1), "toolu_back");
    subagent(&mut f, &back, Some(&TaskId("t2".into())));
    f.ev(CanonicalEvent::ItemResult {
        id: back.clone(),
        result: ok("started in the background"),
    });
    assert_eq!(ended(&f, &back), None);
    // One still waiting for its result is cut short too.
    let cut = ItemId::tool(RunSeq(1), "toolu_cut");
    subagent(&mut f, &cut, None);
    let at = f.offset;
    f.ev(run_ended());
    for id in [&back, &cut] {
        assert_eq!(ended(&f, id), Some(1_000 + at as i64));
        assert!(matches!(
            &f.view.get(id).body,
            ItemBody::Subagent { result: Some(r), .. } if r.outcome == ToolOutcome::Interrupted
        ));
    }
    assert!(f.state.open.is_empty());
}

/// A background subagent ends as its task did, and a turn ending while a
/// subagent of it still waits for its result, with no task running, cuts
/// it short then. Neither still runs.
#[test]
fn a_subagent_ends_as_its_task_or_turn_does() {
    fn subagent(f: &mut Fold, id: &ItemId) {
        f.ev(started(id, ItemKind::Subagent {}, main(), None));
        f.ev(completed(
            id,
            main(),
            None,
            ItemBody::Subagent {
                task: None,
                description: "look".into(),
                prompt: "p".into(),
                result: None,
                ended_ms: None,
                agent: Default::default(),
            },
        ));
    }
    fn task_update(task: &TaskId, item: &ItemId, status: TaskStatus) -> CanonicalEvent {
        CanonicalEvent::TaskUpdated {
            task: TaskState {
                status,
                item: Some(item.clone()),
                ..TaskState::started(task.clone(), TaskKind::Subagent, "look")
            },
        }
    }
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    for (n, (status, outcome)) in [
        (TaskStatus::Failed, ToolOutcome::Error),
        (TaskStatus::Stopped, ToolOutcome::Interrupted),
        (TaskStatus::Completed, ToolOutcome::Success),
    ]
    .into_iter()
    .enumerate()
    {
        let id = ItemId::tool(RunSeq(1), &format!("toolu_back{n}"));
        let task = TaskId(format!("t{n}"));
        subagent(&mut f, &id);
        f.ev(task_update(&task, &id, TaskStatus::Running));
        f.ev(CanonicalEvent::ItemResult {
            id: id.clone(),
            result: ok("started in the background"),
        });
        assert!(f.view.get(&id).subagent_runs());
        let at = f.offset;
        f.ev(task_update(&task, &id, status));
        let item = f.view.get(&id);
        assert!(!item.subagent_runs(), "{status:?}");
        assert!(
            matches!(
                &item.body,
                ItemBody::Subagent { result: Some(r), ended_ms: Some(end), .. }
                    if r.outcome == outcome && *end == 1_000 + at as i64
            ),
            "{status:?}: {item:?}"
        );
    }

    let waiting = ItemId::tool(RunSeq(1), "toolu_waiting");
    subagent(&mut f, &waiting);
    assert!(f.view.get(&waiting).subagent_runs());
    let at = f.offset;
    f.ev(turn_ended(1, 1, TurnOutcome::Interrupted {}));
    let item = f.view.get(&waiting);
    assert_eq!(item.status, ItemStatus::Interrupted);
    assert!(!item.subagent_runs());
    assert!(matches!(
        item.body,
        ItemBody::Subagent { ended_ms: Some(end), .. } if end == 1_000 + at as i64
    ));
    assert!(f.state.open.is_empty());
}

/// A detached subagent's acknowledged launch closes its item with no end:
/// the parent's turn and run ending after it leave it be. A failed launch
/// ends as any call does.
#[test]
fn a_detached_launch_leaves_the_subagent_unended() {
    fn launch(f: &mut Fold, id: &ItemId) {
        f.ev(started(id, ItemKind::Subagent {}, main(), None));
        f.ev(completed(
            id,
            main(),
            None,
            ItemBody::Subagent {
                task: None,
                description: "Reviewer".into(),
                prompt: "review it".into(),
                result: None,
                ended_ms: None,
                agent: AgentInfo {
                    call: Some("call_1".into()),
                    detached: true,
                    ..Default::default()
                },
            },
        ));
    }
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let ok_id = ItemId::tool(RunSeq(1), "call_1");
    launch(&mut f, &ok_id);
    f.ev(CanonicalEvent::ItemResult {
        id: ok_id.clone(),
        result: ok(""),
    });
    let failed_id = ItemId::tool(RunSeq(1), "call_2");
    launch(&mut f, &failed_id);
    let at = f.offset;
    f.ev(CanonicalEvent::ItemResult {
        id: failed_id.clone(),
        result: ToolResult {
            outcome: ToolOutcome::Error,
            ..ok("no such model")
        },
    });
    // Closed with its result, so the turn's and run's ends don't touch it.
    assert!(f.state.open.is_empty());
    f.ev(turn_ended(1, 1, TurnOutcome::Completed {}));
    f.ev(run_ended());
    let item = f.view.get(&ok_id);
    assert_eq!(item.status, ItemStatus::Complete);
    assert!(item.subagent_launched());
    assert!(!item.subagent_runs());
    assert!(matches!(
        &item.body,
        ItemBody::Subagent { ended_ms: None, result: Some(r), .. } if r.outcome == ToolOutcome::Success
    ));
    let failed = f.view.get(&failed_id);
    assert!(!failed.subagent_launched());
    assert!(matches!(
        failed.body,
        ItemBody::Subagent { ended_ms: Some(end), .. } if end == 1_000 + at as i64
    ));
}

fn rate_limit(status: &str, resets_at_ms: Option<i64>) -> CanonicalEvent {
    CanonicalEvent::RateLimit {
        limit: RateLimitInfo {
            status: status.into(),
            resets_at_ms,
            windows: Vec::new(),
        },
    }
}

#[test]
fn each_turn_outcome_is_kept_until_the_next_turn_starts() {
    for outcome in [
        TurnOutcome::Completed {},
        TurnOutcome::Interrupted {},
        TurnOutcome::Error {
            message: "overloaded".into(),
        },
    ] {
        let mut f = Fold::new();
        f.ev(run_started(1));
        f.ev(turn_started(1, 1, prompt()));
        let since_ms = f.at_ms_of_last();
        assert_eq!(f.live().last_turn_end, None);
        f.ev(turn_ended(1, 1, outcome.clone()));
        let end = TurnEnd {
            turn: turn(1, 1),
            outcome: outcome.clone(),
            since_ms,
            at_ms: f.at_ms_of_last(),
        };
        assert_eq!(f.live().last_turn_end.as_ref(), Some(&end));

        // A quiet exit keeps it; a newer turn of a later run clears it.
        f.ev(run_ended());
        assert_eq!(f.live().last_turn_end.as_ref(), Some(&end));
        assert!(matches!(
            f.live().run,
            RunState::Ended { cut_turn: None, .. }
        ));
        f.ev(run_started(2));
        assert_eq!(f.live().last_turn_end.as_ref(), Some(&end));
        f.ev(turn_started(2, 1, prompt()));
        assert_eq!(f.live().last_turn_end, None);
    }
}

#[test]
fn rate_limit_rejections_form_episodes_of_their_run() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(rate_limit("allowed_warning", Some(50_000)));
    assert_eq!(f.live().rate_limit_rejection, None);

    f.ev(rate_limit("rejected", None));
    let first = f.live().rate_limit_rejection.clone().unwrap();
    assert_eq!(first.run, RunSeq(1));
    assert_eq!(first.since_ms, f.at_ms_of_last());
    assert_eq!(first.resets_at_ms, None);

    // A repeat keeps its identity and learns the reset time; one without a
    // time keeps it; a status this doesn't know changes nothing.
    f.ev(rate_limit("rejected", Some(5_000)));
    f.ev(rate_limit("rejected", None));
    f.ev(rate_limit("something_new", None));
    let episode = f.live().rate_limit_rejection.clone().unwrap();
    assert_eq!(
        (episode.offset, episode.since_ms),
        (first.offset, first.since_ms)
    );
    assert_eq!(episode.resets_at_ms, Some(5_000));
    assert!(episode.active_at(4_999));
    assert!(!episode.active_at(5_000));

    // Allowed again ends it; the next rejection is another episode.
    f.ev(rate_limit("allowed", None));
    assert_eq!(f.live().rate_limit_rejection, None);
    f.ev(rate_limit("rejected", Some(1_000)));
    let second = f.live().rate_limit_rejection.clone().unwrap();
    assert_ne!(second.offset, first.offset);

    // A rejection after a known reset passed is another episode too.
    f.ev(rate_limit("rejected", None));
    let third = f.live().rate_limit_rejection.clone().unwrap();
    assert_ne!(third.offset, second.offset);

    // With no reset time known the run's end ends it, and a closed run's
    // evidence can't reopen it.
    f.ev(run_ended());
    assert_eq!(f.live().rate_limit_rejection, None);
    f.ev_in(1, rate_limit("rejected", None));
    assert_eq!(f.live().rate_limit_rejection, None);
}

/// A run whose turn a rejection resetting at 90 000 failed.
fn limited_run() -> Fold {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    f.ev(rate_limit("rejected", Some(90_000)));
    let message = "limit".into();
    f.ev(turn_ended(1, 1, TurnOutcome::Error { message }));
    assert!(f.live().limited_turn().is_some());
    f
}

fn run_ended_as(outcome: RunOutcome) -> CanonicalEvent {
    CanonicalEvent::RunEnded { outcome }
}

#[test]
fn a_rejection_of_known_reset_outlasts_its_run() {
    for outcome in [
        RunOutcome::Exited {
            status: Some(1),
            signal: None,
        },
        RunOutcome::Interrupted {
            reason: crate::InterruptReason::HostRestart,
        },
        RunOutcome::IdleStopped {},
        RunOutcome::Restarted {},
    ] {
        let restarted = outcome == RunOutcome::Restarted {};
        let mut f = limited_run();
        let episode = f.live().rate_limit_rejection.clone();
        f.ev(run_ended_as(outcome));
        assert_eq!(f.live().rate_limit_rejection, episode);
        assert!(f.live().limited_turn().is_some());

        // A run chasm restarted waits on; any other is there to go on.
        f.ev(run_started(2));
        assert_eq!(f.live().limited_turn().is_some(), restarted);
        assert_eq!(f.live().rate_limit_rejection.is_some(), restarted);
        // Its turn finds out whether the limit still holds.
        f.ev(turn_started(2, 1, prompt()));
        assert_eq!(f.live().rate_limit_rejection, None);
    }

    let mut f = limited_run();
    f.ev(run_ended_as(RunOutcome::Stopped {}));
    assert_eq!(f.live().rate_limit_rejection, None, "stopped for good");

    // Allowed again before the reset, reported or shown by a turn.
    let mut f = limited_run();
    f.ev(rate_limit("allowed", None));
    f.ev(run_ended());
    assert_eq!(f.live().rate_limit_rejection, None);
    let mut f = limited_run();
    f.ev(turn_started(1, 2, prompt()));
    f.ev(turn_ended(1, 2, TurnOutcome::Completed {}));
    f.ev(run_ended());
    assert_eq!(f.live().rate_limit_rejection, None);

    // A turn cut short lost something the limit doesn't account for.
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    f.ev(rate_limit("rejected", Some(90_000)));
    f.ev(run_ended());
    assert_eq!(f.live().rate_limit_rejection, None);
}

#[test]
fn plan_usage_is_the_latest_report_that_gave_it() {
    let window = |span, used_pct| PlanWindow {
        span,
        used_pct,
        resets_at_ms: Some(90_000),
        group: None,
    };
    let report = |windows: Vec<PlanWindow>| CanonicalEvent::RateLimit {
        limit: RateLimitInfo {
            status: "allowed".into(),
            resets_at_ms: None,
            windows,
        },
    };
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(rate_limit("allowed", None));
    assert_eq!(f.live().plan_usage, None);

    let windows = vec![
        window(PlanSpan::FiveHours, 10),
        window(PlanSpan::SevenDays, 76),
    ];
    f.ev(report(windows.clone()));
    let at_ms = f.at_ms_of_last();
    let expected = Some(PlanUsage { at_ms, windows });
    assert_eq!(f.live().plan_usage, expected);

    // A report without windows, as a rejection can be, leaves it.
    f.ev(rate_limit("rejected", Some(5_000)));
    assert_eq!(f.live().plan_usage, expected);

    f.ev(report(vec![window(PlanSpan::FiveHours, 12)]));
    let usage = f.live().plan_usage.clone().unwrap();
    assert_eq!(usage.at_ms, f.at_ms_of_last());
    assert_eq!(usage.windows, [window(PlanSpan::FiveHours, 12)]);
}

#[test]
fn a_switch_notes_the_model_once_the_session_has_had_a_turn() {
    let mut f = Fold::new();
    let switched = |m: &str| CanonicalEvent::ModelSwitched {
        model: m.to_owned(),
    };
    let model = |m: &str| CanonicalEvent::Context {
        model: Some(m.to_owned()),
        tokens: None,
        window: None,
    };
    f.ev(run_started(1));
    // Before the first turn: nothing to note.
    f.ev(switched("claude-haiku-5-5"));
    assert_eq!(f.live().model.as_deref(), Some("claude-haiku-5-5"));
    f.ev(turn_started(1, 1, prompt()));
    f.ev(turn_ended(1, 1, TurnOutcome::Completed {}));
    // The model it has already, and a model a call reports, aren't switches.
    f.ev(switched("claude-haiku-5-5"));
    f.ev(model("claude-opus-5-5"));
    f.ev(model("claude-haiku-5-5"));
    assert!(notices(&f.view).is_empty());
    f.ev(switched("claude-sonnet-5-5"));
    assert_eq!(
        notices(&f.view),
        [Notice::ModelChanged {
            model: "claude-sonnet-5-5".into()
        }]
    );
    assert_eq!(f.live().model.as_deref(), Some("claude-sonnet-5-5"));
}

#[test]
fn a_goal_is_kept_and_each_change_of_it_noted() {
    use crate::live::{Goal, GoalStatus};
    let mut f = Fold::new();
    let goal = |objective: &str, status, tokens_used| CanonicalEvent::Goal {
        goal: Some(Goal {
            objective: objective.into(),
            status,
            tokens_used,
            token_budget: None,
            time_used_secs: 0,
        }),
    };
    let noted = |objective: &str, status| Notice::Goal {
        objective: objective.into(),
        status,
    };
    f.ev(run_started(1));
    // No goal to clear: nothing changed.
    f.ev(CanonicalEvent::Goal { goal: None });
    assert!(notices(&f.view).is_empty());
    f.ev(goal("ship it", GoalStatus::Active, 0));
    // Its usage alone, as a turn reports it, isn't a change.
    f.ev(goal("ship it", GoalStatus::Active, 500));
    assert_eq!(f.live().goal.as_ref().map(|g| g.tokens_used), Some(500));
    f.ev(goal("ship it", GoalStatus::Complete, 900));
    f.ev(CanonicalEvent::Goal { goal: None });
    assert_eq!(f.live().goal, None);
    assert_eq!(
        notices(&f.view),
        [
            noted("ship it", Some(GoalStatus::Active)),
            noted("ship it", Some(GoalStatus::Complete)),
            noted("ship it", None),
        ]
    );
}

fn user(text: &str) -> ItemBody {
    ItemBody::UserMessage {
        attachments: Vec::new(),
        text: text.into(),
        action: None,
        source: None,
        steers: None,
    }
}

#[test]
fn inline_questions_survive_replay_until_answered_or_skipped() {
    let question = |id: &str| crate::AsyncQuestion {
        id: id.into(),
        title: "Which colour?".into(),
        options: vec![],
    };
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(completed(
        &ItemId::message_block(RunSeq(1), "ask", 0),
        main(),
        None,
        ItemBody::AsyncQuestions {
            context: String::new(),
            questions: vec![question("a"), question("b")],
        },
    ));
    assert_eq!(f.live().pending_questions.len(), 2);
    f.ev(completed(
        &ItemId::user("u1"),
        main(),
        None,
        user(&crate::async_questions::reply(&question("a"), "blue")),
    ));
    f.ev(run_ended());
    f.state = f.view.restored(&f.state);
    f.ev(run_started(2));
    f.ev(completed(
        &ItemId::user("u2"),
        ScopeId::Agent {
            task: TaskId("a1".into()),
        },
        None,
        user("sub task"),
    ));
    assert_eq!(
        f.live().pending_questions,
        [crate::PendingQuestion {
            id: "b".into(),
            asked_ms: 7
        }]
    );
    let mut fork = State::default();
    fork.seed(f.view.in_order().into_iter().cloned().collect());
    assert_eq!(fork.live().pending_questions, f.live().pending_questions);
    f.ev(completed(
        &ItemId::user("u3"),
        main(),
        None,
        user("move on"),
    ));
    assert!(f.live().pending_questions.is_empty());
}

#[test]
fn the_first_main_prompt_titles_the_session_for_good() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    // A blank prompt, or one a subagent was given, names nothing.
    let agent = ScopeId::Agent {
        task: TaskId("a1".into()),
    };
    f.ev(completed(
        &ItemId::user("u0"),
        agent,
        None,
        user("sub task"),
    ));
    f.ev(completed(&ItemId::user("u1"), main(), None, user("  \n ")));
    assert_eq!(f.state.live().first_prompt, None);
    f.ev(completed(
        &ItemId::user("u2"),
        main(),
        None,
        user("\n  Fix the split invoice rounding  \nin billing"),
    ));
    f.ev(completed(&ItemId::user("u3"), main(), None, user("again")));
    assert_eq!(
        f.state.live().first_prompt.as_deref(),
        Some("Fix the split invoice rounding")
    );
}

#[test]
fn allowed_rules_outlive_their_run_and_its_restart_names_them() {
    let rule = |content: &str| PermissionRule {
        tool: "Bash".into(),
        content: Some(content.into()),
    };
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(CanonicalEvent::RulesAllowed {
        rules: vec![rule("cargo test")],
    });
    f.ev(CanonicalEvent::RulesAllowed {
        rules: vec![rule("cargo test"), rule("ls")],
    });
    f.ev(run_ended());
    assert_eq!(notices(&f.view).len(), 1);
    // The first run started nothing again; the second does.
    f.ev(run_started(2));
    // Its init frame again starts no other.
    f.ev(run_started(2));
    let rules = vec![rule("cargo test"), rule("ls")];
    assert_eq!(f.live().allow_rules, rules);
    assert_eq!(notices(&f.view)[1..], [Notice::Restarted { rules }]);
}

#[test]
fn a_turn_clock_pauses_while_a_request_waits_on_the_user() {
    fn work(f: &Fold) -> WorkClock {
        match f.live().turn {
            TurnState::Running { work, .. } => work,
            TurnState::Idle {} => panic!("no turn runs"),
        }
    }
    let approved = || Resolution::Approved {
        action: None,
        always: false,
        rules: Vec::new(),
        mode: None,
    };
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let start = f.at_ms_of_last();
    assert_eq!(work(&f), WorkClock::start(start));

    // Two requests overlap: the clock pauses at the first and resumes
    // once neither waits.
    let (a, b) = (request(1, "perm-a"), request(1, "perm-b"));
    f.ev(CanonicalEvent::RequestOpened {
        id: a.clone(),
        req: approval(),
    });
    let paused = f.at_ms_of_last();
    let before = paused - start;
    assert_eq!(work(&f), WorkClock::Paused { worked_ms: before });
    f.ev(CanonicalEvent::RequestOpened {
        id: b.clone(),
        req: approval(),
    });
    f.ev(CanonicalEvent::RequestResolved {
        id: a,
        how: approved(),
    });
    assert_eq!(work(&f), WorkClock::Paused { worked_ms: before });
    f.ev(CanonicalEvent::RequestResolved {
        id: b,
        how: approved(),
    });
    let resumed = f.at_ms_of_last();
    assert_eq!(
        work(&f),
        WorkClock::Running {
            since_ms: resumed,
            prior_ms: before
        }
    );
    assert_eq!(work(&f).worked_ms(resumed + 500), before + 500);

    // The turn's end keeps what it worked, the wait left out.
    f.ev(turn_ended(1, 1, TurnOutcome::Completed {}));
    let end = f.at_ms_of_last();
    assert_eq!(f.live().last_worked_ms, Some(before + end - resumed));

    // A new turn clears it until it ends in turn.
    f.ev(turn_started(1, 2, prompt()));
    assert_eq!(f.live().last_worked_ms, None);
}

/// A command the harness answered itself made no model call: its turn
/// has no work time to show. The next turn's is kept again.
#[test]
fn a_turn_answered_locally_has_no_work_time() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    // Another turn's answer changes nothing.
    f.ev(CanonicalEvent::AnsweredLocally { turn: turn(1, 2) });
    f.ev(CanonicalEvent::AnsweredLocally { turn: turn(1, 1) });
    f.ev(turn_ended(1, 1, TurnOutcome::Completed {}));
    assert_eq!(f.live().last_worked_ms, None);
    assert!(f.live().last_turn_end.is_some());

    f.ev(turn_started(1, 2, prompt()));
    let start = f.at_ms_of_last();
    f.ev(turn_ended(1, 2, TurnOutcome::Completed {}));
    assert_eq!(f.live().last_worked_ms, Some(f.at_ms_of_last() - start));
}

#[test]
fn a_turn_cut_while_it_waits_keeps_the_work_before_the_wait() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let start = f.at_ms_of_last();
    f.ev(CanonicalEvent::RequestOpened {
        id: request(1, "perm-a"),
        req: approval(),
    });
    let worked = f.at_ms_of_last() - start;
    f.ev(turn_ended(1, 1, TurnOutcome::Interrupted {}));
    assert_eq!(f.live().last_worked_ms, Some(worked));

    // A run's end cuts a turn short and keeps its work too.
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    let start = f.at_ms_of_last();
    f.ev(CanonicalEvent::RequestOpened {
        id: request(1, "perm-b"),
        req: approval(),
    });
    let worked = f.at_ms_of_last() - start;
    f.ev(run_ended());
    assert_eq!(f.live().last_worked_ms, Some(worked));
}

fn flagged_by(agent: Option<&str>) -> Request {
    let mut req = approval();
    if let Request::Approval {
        flagged, subagent, ..
    } = &mut req
    {
        *flagged = Some("Dangerous rm operation".into());
        *subagent = agent.map(|a| TaskId(a.into()));
    }
    req
}

fn mode(mode: &str) -> CanonicalEvent {
    CanonicalEvent::Mode { mode: mode.into() }
}

impl Fold {
    /// Opens request `n`; whether it goes back to the agent.
    fn asks(&mut self, n: u32, req: Request) -> bool {
        let id = request(1, &format!("r{n}"));
        self.ev(CanonicalEvent::RequestOpened {
            id: id.clone(),
            req,
        });
        let back = self.live().sending_back.iter().any(|r| r.id == id);
        let open = self.live().open_requests.iter().any(|r| r.id == id);
        assert_ne!(back, open);
        back
    }

    fn denied(&mut self, n: u32, sent_back: bool) {
        self.ev(CanonicalEvent::RequestResolved {
            id: request(1, &format!("r{n}")),
            how: Resolution::Denied {
                action: None,
                message: Some("no".into()),
                sent_back,
            },
        });
    }
}

#[test]
fn a_flagged_call_goes_back_only_while_permissions_are_bypassed() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    assert!(!f.asks(1, flagged_by(None)), "no mode reported");
    f.ev(mode("bypassPermissions"));
    assert!(!f.asks(2, approval()), "not flagged");
    assert!(f.asks(3, flagged_by(None)));
    // It never reads as waiting on the user.
    let item = f.view.get(&ItemId::request(&request(1, "r3")));
    assert!(matches!(
        &item.body,
        ItemBody::Request {
            resolution: Some(Resolution::Denied {
                sent_back: true,
                ..
            }),
            ..
        }
    ));
    f.denied(3, true);
    assert!(f.live().sending_back.is_empty());
    // A mode switched to mid-turn counts from the next request on.
    f.ev(mode("default"));
    assert!(!f.asks(4, flagged_by(None)));
    f.ev(mode("bypassPermissions"));
    assert!(f.asks(5, flagged_by(None)));
    assert_eq!(f.live().open_requests.len(), 3);
}

#[test]
fn flagged_calls_in_a_row_reach_the_user() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(mode("bypassPermissions"));
    f.ev(turn_started(1, 1, prompt()));
    let max = MAX_SENT_BACK as u32;
    for n in 0..max {
        assert!(f.asks(n, flagged_by(None)));
        f.denied(n, true);
    }
    assert!(!f.asks(10, flagged_by(None)));
    // A subagent has a count of its own.
    for n in 20..20 + max {
        assert!(f.asks(n, flagged_by(Some("a1"))));
        f.denied(n, true);
    }
    assert!(!f.asks(30, flagged_by(Some("a1"))));
    assert!(f.asks(40, flagged_by(Some("a2"))));
    // The user's answer to one agent starts its count again, and no other's.
    f.denied(10, false);
    assert!(f.asks(50, flagged_by(None)));
    assert!(!f.asks(51, flagged_by(Some("a1"))));
    // So does a new turn, for all.
    f.ev(turn_ended(1, 1, TurnOutcome::Completed {}));
    f.ev(turn_started(1, 2, prompt()));
    assert!(f.asks(60, flagged_by(Some("a1"))));
}

#[test]
fn a_flagged_call_the_agent_withdraws_or_dies_with_is_not_left_behind() {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(mode("bypassPermissions"));
    f.ev(turn_started(1, 1, prompt()));
    assert!(f.asks(1, flagged_by(None)));
    f.ev(CanonicalEvent::RequestResolved {
        id: request(1, "r1"),
        how: Resolution::Cancelled {},
    });
    assert!(f.live().sending_back.is_empty());
    assert!(f.asks(2, flagged_by(None)));
    f.ev(run_ended());
    assert!(f.live().sending_back.is_empty());
    let item = f.view.get(&ItemId::request(&request(1, "r2")));
    assert!(matches!(
        &item.body,
        ItemBody::Request {
            resolution: Some(Resolution::Expired {}),
            ..
        }
    ));
}
