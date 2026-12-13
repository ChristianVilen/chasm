//! A subagent's launch item, task, progress, steps and report. Its
//! builders are for every test of the reducer that needs a subagent.

use super::*;
use crate::item::{FileStat, SubagentOutcome, SubagentPhase, SubagentStats};
use crate::live::{
    STEP_TAPE_ENDED_MAX, STEP_TAPE_MAX, Step, StepKind, StepMark, StepState, StepTape,
    TASK_ACTIVITY_MAX, TaskProgress,
};

/// A fold with run 1 and its first turn under way.
pub(super) fn begun() -> Fold {
    let mut f = Fold::new();
    f.ev(run_started(1));
    f.ev(turn_started(1, 1, prompt()));
    f
}

pub(super) fn tool(id: &str) -> ItemId {
    ItemId::tool(RunSeq(1), id)
}

pub(super) fn task_id(id: &str) -> TaskId {
    TaskId(id.into())
}

/// The completed launch item of a subagent that `agent` describes.
pub(super) fn launch(id: &ItemId, description: &str, agent: AgentInfo) -> CanonicalEvent {
    let body = ItemBody::Subagent {
        task: None,
        description: description.into(),
        prompt: "go".into(),
        result: None,
        ended_ms: None,
        agent,
    };
    completed(id, main(), None, body)
}

/// A launch into the background that named `model`.
pub(super) fn background(model: &str) -> AgentInfo {
    AgentInfo {
        requested_model: Some(model.into()),
        background: true,
        ..AgentInfo::default()
    }
}

/// What the call that launched a background subagent returned.
pub(super) fn acknowledged(id: &ItemId) -> CanonicalEvent {
    CanonicalEvent::SubagentInfo {
        id: id.clone(),
        agent: AgentInfo {
            background: true,
            agent_id: Some("agent-7".into()),
            output_file: Some("/tmp/agent-7.output".into()),
            launch_ack: Some("Async agent launched".into()),
            ..AgentInfo::default()
        },
    }
}

/// Subagent `id` running in the foreground for `item`.
pub(super) fn subagent(id: &str, item: &ItemId) -> TaskState {
    TaskState {
        item: Some(item.clone()),
        ..TaskState::started(task_id(id), TaskKind::Subagent, "explore")
    }
}

/// Subagent `id` running in the background for `item`.
pub(super) fn background_task(id: &str, item: &ItemId) -> TaskState {
    TaskState {
        backgrounded: true,
        ..subagent(id, item)
    }
}

pub(super) fn updated(task: &TaskState) -> CanonicalEvent {
    CanonicalEvent::TaskUpdated { task: task.clone() }
}

pub(super) fn ended(task: &TaskState, status: TaskStatus) -> CanonicalEvent {
    CanonicalEvent::TaskUpdated {
        task: TaskState {
            status,
            ..task.clone()
        },
    }
}

pub(super) fn progress(task: &str, activity: &str, steps: u32, tokens: u64) -> CanonicalEvent {
    CanonicalEvent::TaskProgress {
        task: task_id(task),
        progress: TaskProgress {
            activity: Some(activity.into()),
            tool: None,
            steps: Some(steps),
            tokens: Some(tokens),
        },
    }
}

pub(super) fn reported(task: &str, text: Option<&str>, stats: SubagentStats) -> CanonicalEvent {
    CanonicalEvent::SubagentReported {
        task: task_id(task),
        text: text.map(str::to_owned),
        stats,
    }
}

pub(super) fn file(path: &str, added: u32, removed: u32) -> FileStat {
    FileStat {
        path: path.into(),
        added,
        removed,
    }
}

/// Every report item, in timeline order.
pub(super) fn reports(rows: &Rows) -> Vec<&Item> {
    (rows.in_order().into_iter())
        .filter(|item| matches!(item.body, ItemBody::SubagentReport { .. }))
        .collect()
}

pub(super) fn agent_of(item: &Item) -> &AgentInfo {
    match &item.body {
        ItemBody::Subagent { agent, .. } => agent,
        other => panic!("not a subagent: {other:?}"),
    }
}

pub(super) fn ended_ms(item: &Item) -> Option<i64> {
    match item.body {
        ItemBody::Subagent { ended_ms, .. } => ended_ms,
        _ => None,
    }
}

/// Folds `events` in one go, and again resuming from a serialized
/// checkpoint at every watermark: both must give the same state and rows.
pub(super) fn assert_replays(events: &[CanonicalEvent]) {
    let fold = |events: &[CanonicalEvent], from: usize, mut state: State, mut rows: Rows| {
        let mut checkpoints = Vec::new();
        for (n, event) in events.iter().enumerate() {
            let n = from + n;
            let changes = state.apply(&evidence(1, n as u64 * 100), event.clone());
            rows.commit(&changes);
            if state.at_watermark() {
                let saved = serde_json::to_string(&state).unwrap();
                checkpoints.push((n, saved, rows.clone()));
            }
        }
        (state, rows, checkpoints)
    };
    let (state, rows, checkpoints) = fold(events, 0, State::default(), Rows::default());
    assert!(checkpoints.len() > 2, "nothing to resume from");
    for (at, saved, committed) in checkpoints {
        let resumed: State = serde_json::from_str(&saved).unwrap();
        let (resumed, resumed_rows, _) = fold(&events[at + 1..], at + 1, resumed, committed);
        assert_eq!(resumed, state, "state after resuming at {at}");
        assert_eq!(resumed_rows, rows, "rows after resuming at {at}");
    }
}

#[test]
fn a_launch_and_its_task_meet_in_either_order() {
    let sub = tool("toolu_a");
    let info = AgentInfo {
        model: Some("claude-haiku-5".into()),
        agent_type: Some("Explore".into()),
        ..background("haiku")
    };
    let launched = launch(&sub, "explore", info.clone());
    let task = updated(&background_task("a1", &sub));
    for events in [[launched.clone(), task.clone()], [task, launched]] {
        let mut f = begun();
        for event in events {
            f.ev(event);
        }
        // One identity: the item names the task, the task the item.
        let item = f.view.get(&sub);
        assert!(matches!(
            &item.body,
            ItemBody::Subagent { task: Some(t), agent, result: None, ended_ms: None, .. }
                if *t == task_id("a1") && *agent == info
        ));
        let task = f.live().task(&task_id("a1")).unwrap();
        assert_eq!(task.item, Some(sub.clone()));
        // The task names what its launch item does.
        assert_eq!(task.model.as_deref(), Some("claude-haiku-5"));
        assert_eq!(task.agent_type.as_deref(), Some("Explore"));
        assert_eq!(item.subagent_phase(f.live()), Some(SubagentPhase::Working));
        assert_eq!(f.live().live_subagents().count(), 1);
        assert!(reports(&f.view).is_empty());
    }
}

#[test]
fn launch_metadata_adds_up_and_reaches_the_task() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(started(&sub, ItemKind::Subagent {}, main(), None));
    // Still being written, with no task: starting.
    assert_eq!(
        f.view.get(&sub).subagent_phase(f.live()),
        Some(SubagentPhase::Starting)
    );
    f.ev(launch(&sub, "explore", background("haiku")));
    f.ev(updated(&background_task("a1", &sub)));
    assert_eq!(
        f.live().task(&task_id("a1")).unwrap().model.as_deref(),
        Some("haiku")
    );

    let changes = f.ev(acknowledged(&sub));
    assert_eq!(changes.len(), 1);
    // Told again, it changes nothing.
    assert!(f.ev(acknowledged(&sub)).is_empty());
    f.ev(CanonicalEvent::SubagentInfo {
        id: sub.clone(),
        agent: AgentInfo {
            model: Some("claude-haiku-5".into()),
            agent_type: Some("Explore".into()),
            ..AgentInfo::default()
        },
    });
    let agent = agent_of(f.view.get(&sub));
    assert_eq!(
        *agent,
        AgentInfo {
            model: Some("claude-haiku-5".into()),
            requested_model: Some("haiku".into()),
            agent_type: Some("Explore".into()),
            background: true,
            agent_id: Some("agent-7".into()),
            output_file: Some("/tmp/agent-7.output".into()),
            launch_ack: Some("Async agent launched".into()),
            ..AgentInfo::default()
        }
    );
    // The acknowledgement is no result: the item still awaits its end.
    assert_eq!(result_of(f.view.get(&sub)), None);
    let task = f.live().task(&task_id("a1")).unwrap();
    assert_eq!(task.model.as_deref(), Some("claude-haiku-5"));
    assert_eq!(task.agent_type.as_deref(), Some("Explore"));

    // A later completion of the launch that tells less drops nothing.
    f.ev(launch(&sub, "explore the dock", AgentInfo::default()));
    let item = f.view.get(&sub);
    assert_eq!(
        agent_of(item).launch_ack.as_deref(),
        Some("Async agent launched")
    );
    assert!(matches!(
        &item.body,
        ItemBody::Subagent { description, .. } if description == "explore the dock"
    ));
    // Nothing of an item that isn't open, or isn't a subagent.
    let other = tool("toolu_bash");
    f.ev(completed(&other, main(), None, bash("ls")));
    assert!(
        f.ev(CanonicalEvent::SubagentInfo {
            id: other,
            agent: background("opus"),
        })
        .is_empty()
    );
    assert!(f.ev(acknowledged(&tool("toolu_unknown"))).is_empty());
}

#[test]
fn a_background_launch_outlives_its_lead_turn_and_reports_once_it_ends() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    f.ev(acknowledged(&sub));
    // Acknowledged, it works on past its turn though no task is told yet.
    f.ev(turn_ended(1, 1, TurnOutcome::Completed {}));
    let item = f.view.get(&sub);
    assert_eq!(item.status, ItemStatus::Complete);
    assert_eq!(result_of(item), None);
    assert_eq!(ended_ms(item), None);
    assert_eq!(item.subagent_phase(f.live()), Some(SubagentPhase::Working));
    assert!(f.state.at_watermark());

    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    f.ev(progress("a1", "Reading dock.rs", 3, 1_200));

    // The lead is on another turn when it ends.
    f.ev(turn_started(1, 2, prompt()));
    let before = ItemId::message_block(RunSeq(1), "m2", 0);
    f.ev(completed(&before, main(), None, text("meanwhile")));
    let changes = f.ev(ended(&task, TaskStatus::Completed));
    let at_ms = f.at_ms_of_last();
    let after = ItemId::message_block(RunSeq(1), "m2", 1);
    f.ev(completed(&after, main(), None, text("and on")));

    let report_id = ItemId::subagent_report(RunSeq(1), &task_id("a1"));
    let [report] = reports(&f.view)[..] else {
        panic!("one report, got {:?}", reports(&f.view));
    };
    assert_eq!(report.id, report_id);
    // In the main timeline where it ended, and in no turn's work.
    assert_eq!(report.scope, main());
    assert_eq!(report.turn, None);
    assert_eq!(report.at_ms, at_ms);
    let order: Vec<_> = f.view.in_order().into_iter().map(|i| &i.id).collect();
    let at = |id: &ItemId| order.iter().position(|i| *i == id).unwrap();
    assert!(at(&sub) < at(&before));
    assert!(at(&before) < at(&report_id));
    assert!(at(&report_id) < at(&after));
    assert_eq!(
        report.body,
        ItemBody::SubagentReport {
            task: task_id("a1"),
            launch: Some(sub.clone()),
            title: "explore".into(),
            model: Some("haiku".into()),
            agent_type: None,
            outcome: SubagentOutcome::Finished,
            text: None,
            stats: SubagentStats {
                duration_ms: Some(at_ms - task_started(&f, "a1")),
                steps: Some(3),
                tokens: Some(1_200),
                ..SubagentStats::default()
            },
            output_file: Some("/tmp/agent-7.output".into()),
        }
    );

    // Its launch item ended with it: a result with no text, and the
    // report's name. Both were handed over in that one step.
    assert_eq!(changes.len(), 2);
    let item = f.view.get(&sub);
    assert_eq!(
        result_of(item),
        Some(&ToolResult {
            outcome: ToolOutcome::Success,
            preview: String::new(),
            full: None,
            exit_code: None,
            patch: Vec::new(),
        })
    );
    assert_eq!(ended_ms(item), Some(at_ms));
    assert_eq!(agent_of(item).report, Some(report_id));
    assert_eq!(
        agent_of(item).launch_ack.as_deref(),
        Some("Async agent launched")
    );
    assert_eq!(item.subagent_phase(f.live()), Some(SubagentPhase::Finished));
    assert_eq!(f.live().live_subagents().count(), 0);
    assert!(matches!(f.live().turn, TurnState::Running { .. }));
}

fn task_started(f: &Fold, id: &str) -> i64 {
    (f.live().task(&task_id(id)).unwrap().started_ms).expect("the reducer times its start")
}

#[test]
fn a_launch_into_the_background_never_acknowledged_ends_with_its_turn() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    f.ev(turn_ended(1, 1, TurnOutcome::Completed {}));
    let item = f.view.get(&sub);
    assert_eq!(item.status, ItemStatus::Interrupted);
    assert_eq!(item.subagent_phase(f.live()), Some(SubagentPhase::Stopped));
    assert!(reports(&f.view).is_empty());
}

#[test]
fn what_is_told_after_its_end_fills_the_one_report_in_place() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    f.ev(progress("a1", "Editing", 4, 900));
    f.ev(ended(&task, TaskStatus::Completed));
    let report_id = ItemId::subagent_report(RunSeq(1), &task_id("a1"));
    let seq = f.view.0[&report_id].0;
    let later = ItemId::message_block(RunSeq(1), "m1", 0);
    f.ev(completed(&later, main(), None, text("later")));

    // The notification tells more than the status did.
    let told = SubagentStats {
        duration_ms: Some(42_000),
        steps: None,
        tokens: Some(5_000),
        files: vec![file("src/dock.rs", 12, 3), file("src/rows.rs", 1, 0)],
        ..SubagentStats::default()
    };
    let changes = f.ev(reported("a1", Some("All done."), told.clone()));
    // One upsert, of the same item at the same place: `Rows` would have
    // refused another seq.
    assert!(matches!(
        &changes[..],
        [ItemChange::Upsert { seq: s, item }] if *s == seq && item.id == report_id
    ));
    let [report] = reports(&f.view)[..] else {
        panic!("one report");
    };
    let ItemBody::SubagentReport {
        text,
        stats,
        outcome,
        ..
    } = &report.body
    else {
        unreachable!()
    };
    assert_eq!(text.as_deref(), Some("All done."));
    assert_eq!(*outcome, SubagentOutcome::Finished);
    // What the notification left out stays as progress had it.
    assert_eq!(
        *stats,
        SubagentStats {
            steps: Some(4),
            ..told.clone()
        }
    );
    assert_eq!(stats.lines(), Some((13, 3)));
    let order: Vec<_> = f.view.in_order().into_iter().map(|i| &i.id).collect();
    assert_eq!(order.last(), Some(&&later));

    // The same again changes nothing; less doesn't take anything away.
    assert!(f.ev(reported("a1", Some("All done."), told)).is_empty());
    assert!(
        f.ev(reported("a1", None, SubagentStats::default()))
            .is_empty()
    );
    assert_eq!(reports(&f.view).len(), 1);
    // The launch item closed with its task: it isn't touched again.
    assert_eq!(*agent_of(f.view.get(&sub)).stats, SubagentStats::default());
}

#[test]
fn what_is_told_before_its_end_is_in_the_report_from_the_start() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    let told = SubagentStats {
        files: vec![file("a.rs", 2, 2)],
        ..SubagentStats::default()
    };
    assert!(f.ev(reported("a1", Some("Found it."), told)).is_empty());
    let changes = f.ev(ended(&task, TaskStatus::Failed));
    assert_eq!(changes.len(), 2);
    let [report] = reports(&f.view)[..] else {
        panic!("one report");
    };
    assert!(matches!(
        &report.body,
        ItemBody::SubagentReport { text: Some(text), outcome: SubagentOutcome::Failed, stats, .. }
            if text == "Found it." && stats.files.len() == 1
    ));
    let item = f.view.get(&sub);
    assert_eq!(result_of(item).unwrap().outcome, ToolOutcome::Error);
    assert_eq!(item.subagent_phase(f.live()), Some(SubagentPhase::Failed));
}

#[test]
fn a_task_ending_again_makes_no_second_report() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    f.ev(ended(&task, TaskStatus::Stopped));
    let first = f.view.clone();
    assert_eq!(reports(&first).len(), 1);

    for status in [
        TaskStatus::Stopped,
        TaskStatus::Completed,
        TaskStatus::Failed,
    ] {
        assert!(f.ev(ended(&task, status)).is_empty(), "{status:?}");
    }
    // Nor does it running and ending once more.
    f.ev(updated(&task));
    assert!(f.ev(ended(&task, TaskStatus::Completed)).is_empty());
    assert_eq!(f.view, first);
    let [report] = reports(&f.view)[..] else {
        panic!("one report");
    };
    assert!(matches!(
        report.body,
        ItemBody::SubagentReport {
            outcome: SubagentOutcome::Stopped,
            ..
        }
    ));
    assert_eq!(
        result_of(f.view.get(&sub)).unwrap().outcome,
        ToolOutcome::Interrupted
    );
}

#[test]
fn progress_is_kept_while_it_runs_and_ignored_once_it_ended() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    assert!(f.ev(progress("a1", "Reading dock.rs", 1, 100)).is_empty());
    f.ev(CanonicalEvent::TaskProgress {
        task: task_id("a1"),
        progress: TaskProgress {
            tool: Some("Grep".into()),
            steps: Some(2),
            ..TaskProgress::default()
        },
    });
    let running = TaskProgress {
        activity: Some("Reading dock.rs".into()),
        tool: Some("Grep".into()),
        steps: Some(2),
        tokens: Some(100),
    };
    assert_eq!(f.live().task(&task_id("a1")).unwrap().progress, running);
    // A status that says nothing of progress keeps it.
    f.ev(updated(&task));
    assert_eq!(f.live().task(&task_id("a1")).unwrap().progress, running);
    // What it is doing is cut, on a character.
    f.ev(progress("a1", &"é".repeat(TASK_ACTIVITY_MAX), 3, 300));
    let activity = (f.live().task(&task_id("a1")).unwrap().progress.activity).clone();
    assert_eq!(activity.unwrap().len(), TASK_ACTIVITY_MAX);
    // Progress of a task never reported starts none.
    f.ev(progress("zz", "Ghost", 1, 1));
    assert!(f.live().task(&task_id("zz")).is_none());

    f.ev(ended(&task, TaskStatus::Completed));
    let ended_task = f.live().task(&task_id("a1")).unwrap().clone();
    let rows = f.view.clone();
    // Late progress neither revives it nor changes what it came to.
    assert!(f.ev(progress("a1", "Still going", 9, 9_000)).is_empty());
    assert_eq!(f.live().task(&task_id("a1")), Some(&ended_task));
    assert_eq!(ended_task.status, TaskStatus::Completed);
    assert_eq!(f.live().live_subagents().count(), 0);
    assert_eq!(f.view, rows);
    assert_eq!(
        f.view.get(&sub).subagent_phase(f.live()),
        Some(SubagentPhase::Finished)
    );
}

#[test]
fn a_run_ending_stops_its_subagents_and_makes_no_report() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    f.ev(acknowledged(&sub));
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    f.ev(progress("a1", "Reading", 1, 10));
    f.ev(reported("a1", Some("partial"), SubagentStats::default()));
    f.ev(CanonicalEvent::RequestOpened {
        id: request(1, "r1"),
        req: Request::Approval {
            tool: "Bash".into(),
            input: json!({ "command": "ls" }),
            item: None,
            always: None,
            options: None,
            subagent: Some(task_id("a1")),
        },
    });
    assert_eq!(
        f.view.get(&sub).subagent_phase(f.live()),
        Some(SubagentPhase::NeedsApproval)
    );
    f.ev(turn_ended(1, 1, TurnOutcome::Completed {}));
    assert_eq!(f.live().live_subagents().count(), 1);

    f.ev(CanonicalEvent::RunEnded {
        outcome: RunOutcome::Interrupted {
            reason: crate::event::InterruptReason::ShimCrash,
        },
    });
    let at_ms = f.at_ms_of_last();
    // Nothing of it is live any more.
    assert_eq!(f.live().live_subagents().count(), 0);
    assert!(f.live().open_requests.is_empty());
    assert_eq!(
        f.live().task(&task_id("a1")).unwrap().status,
        TaskStatus::Stopped
    );
    assert!(f.state.open.is_empty());
    let item = f.view.get(&sub);
    assert_eq!(result_of(item).unwrap().outcome, ToolOutcome::Interrupted);
    assert_eq!(ended_ms(item), Some(at_ms));
    assert_eq!(agent_of(item).report, None);
    assert_eq!(item.subagent_phase(f.live()), Some(SubagentPhase::Stopped));
    assert!(reports(&f.view).is_empty());

    // Nor does the next run revive it, or what was told of it.
    f.ev(run_started(2));
    assert!(f.live().tasks.is_empty());
    assert!(f.state.reported.is_empty() && f.state.reports.is_empty());
    assert!(f.ev_in(1, ended(&task, TaskStatus::Completed)).is_empty());
    assert!(
        f.ev_in(1, reported("a1", Some("late"), SubagentStats::default()))
            .is_empty()
    );
    assert!(f.ev(progress("a1", "late", 1, 1)).is_empty());
    assert!(reports(&f.view).is_empty());
    assert!(f.state.reported.is_empty());
    assert_eq!(
        f.view.get(&sub).subagent_phase(f.live()),
        Some(SubagentPhase::Stopped)
    );
}

#[test]
fn a_subagent_that_reports_in_its_result_gets_no_report_item() {
    // In the foreground: its result is its report.
    let mut f = begun();
    let sub = tool("toolu_fg");
    f.ev(launch(&sub, "explore", AgentInfo::default()));
    let task = subagent("f1", &sub);
    f.ev(updated(&task));
    f.ev(ended(&task, TaskStatus::Completed));
    assert_eq!(result_of(f.view.get(&sub)), None);
    // Its figures go on its launch item, and its text nowhere but there.
    let told = SubagentStats {
        duration_ms: Some(9_000),
        steps: Some(7),
        tokens: Some(700),
        ..SubagentStats::default()
    };
    f.ev(reported("f1", Some("dropped"), told.clone()));
    f.ev(CanonicalEvent::ItemResult {
        id: sub.clone(),
        result: ok("The answer."),
    });
    let item = f.view.get(&sub);
    assert_eq!(result_of(item).unwrap().preview, "The answer.");
    assert_eq!(*agent_of(item).stats, told);
    assert_eq!(agent_of(item).report, None);
    assert_eq!(item.subagent_phase(f.live()), Some(SubagentPhase::Finished));

    // In the background, with a result before its task ends: held open
    // until then, and ended as the task did.
    let held = tool("toolu_held");
    f.ev(launch(&held, "review", AgentInfo::default()));
    let task = background_task("b1", &held);
    f.ev(updated(&task));
    f.ev(CanonicalEvent::ItemResult {
        id: held.clone(),
        result: ok("Its report."),
    });
    assert_eq!(ended_ms(f.view.get(&held)), None);
    f.ev(ended(&task, TaskStatus::Failed));
    let item = f.view.get(&held);
    assert_eq!(result_of(item).unwrap().preview, "Its report.");
    assert_eq!(result_of(item).unwrap().outcome, ToolOutcome::Error);
    assert_eq!(ended_ms(item), Some(f.at_ms_of_last()));

    // In the background, with a result that ended its launch item first.
    let failed = tool("toolu_failed");
    f.ev(launch(&failed, "review", AgentInfo::default()));
    let task = background_task("b2", &failed);
    f.ev(updated(&task));
    f.ev(CanonicalEvent::ItemResult {
        id: failed.clone(),
        result: ToolResult {
            outcome: ToolOutcome::Error,
            ..ok("no such agent")
        },
    });
    f.ev(ended(&task, TaskStatus::Failed));
    // What is told of one that has ended elsewhere isn't kept.
    f.ev(reported("b2", Some("late"), SubagentStats::default()));
    assert!(f.state.reported.is_empty());

    assert!(reports(&f.view).is_empty());
    // A background command is no subagent.
    let bash = TaskState {
        backgrounded: true,
        ..TaskState::started(task_id("sh1"), TaskKind::Bash, "npm run dev")
    };
    f.ev(updated(&bash));
    f.ev(ended(&bash, TaskStatus::Completed));
    assert!(reports(&f.view).is_empty());
}

#[test]
fn a_subagents_own_task_is_neither_the_agents_nor_a_subagent() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    let own = TaskState {
        backgrounded: true,
        ..TaskState::started(task_id("sh0"), TaskKind::Bash, "pnpm dev")
    };
    let child = TaskState {
        backgrounded: true,
        parent: Some(task_id("a1")),
        ..TaskState::started(task_id("sh1"), TaskKind::Bash, "cargo test")
    };
    // A subagent of the subagent's own is the subagent's to show.
    let nested = TaskState {
        parent: Some(task_id("a1")),
        ..background_task("a2", &tool("toolu_nested"))
    };
    f.ev(updated(&own));
    f.ev(updated(&child));
    f.ev(updated(&nested));
    let ids = |tasks: Vec<&TaskState>| -> Vec<String> {
        tasks.into_iter().map(|t| t.id.0.clone()).collect()
    };
    let children_of = |f: &Fold, parent: &str| -> Vec<String> {
        ids(f
            .live()
            .tasks
            .iter()
            .filter(|t| t.parent == Some(task_id(parent)))
            .collect())
    };
    assert_eq!(ids(f.live().live_subagents().collect()), ["a1"]);
    assert_eq!(ids(f.live().own_background_tasks().collect()), ["sh0"]);
    assert_eq!(children_of(&f, "a1"), ["sh1", "a2"]);
    // An update that doesn't say whose it is keeps it.
    f.ev(updated(&TaskState {
        parent: None,
        ..child.clone()
    }));
    assert_eq!(
        f.live().task(&task_id("sh1")).unwrap().parent,
        Some(task_id("a1"))
    );
    // Its end is no subagent's end.
    f.ev(ended(&child, TaskStatus::Completed));
    assert!(reports(&f.view).is_empty());
    assert_eq!(children_of(&f, "a1"), ["sh1", "a2"]);
    assert_eq!(f.live().live_subagents().count(), 1);
}

#[test]
fn a_launch_item_that_comes_after_its_task_ended_ends_as_the_report_says() {
    for streamed in [false, true] {
        let mut f = begun();
        let sub = tool("toolu_a");
        let task = background_task("a1", &sub);
        f.ev(updated(&task));
        f.ev(ended(&task, TaskStatus::Completed));
        let report_id = ItemId::subagent_report(RunSeq(1), &task_id("a1"));
        let seq = f.view.0[&report_id].0;
        // The task named its launch item before the item came.
        assert!(matches!(
            &f.view.get(&report_id).body,
            ItemBody::SubagentReport { launch: Some(l), title, .. } if *l == sub && title == "explore"
        ));

        if streamed {
            // It has ended from its start, and streams on.
            f.ev(started(&sub, ItemKind::Subagent {}, main(), None));
            let item = f.view.get(&sub);
            assert_eq!(agent_of(item).report, Some(report_id.clone()));
            assert_eq!(ended_ms(item), Some(f.view.get(&report_id).at_ms));
            assert_eq!(item.status, ItemStatus::Streaming);
        }
        f.ev(launch(&sub, "explore", background("haiku")));
        let item = f.view.get(&sub);
        assert_eq!(result_of(item).unwrap().outcome, ToolOutcome::Success);
        assert_eq!(agent_of(item).report, Some(report_id.clone()));
        assert!(ended_ms(item).is_some());
        assert_eq!(item.subagent_phase(f.live()), Some(SubagentPhase::Finished));
        assert!(f.state.open.is_empty(), "streamed: {streamed}");
        // The report stays where it was put.
        assert_eq!(f.view.0[&report_id].0, seq);
        assert_eq!(reports(&f.view).len(), 1);
    }
}

#[test]
fn a_launch_with_its_own_result_named_after_its_report_is_not_the_reports() {
    for completes in [false, true] {
        let mut f = begun();
        let sub = tool("toolu_a");
        f.ev(started(&sub, ItemKind::Subagent {}, main(), None));
        // Its task ends in the background before naming any launch item.
        let task = TaskState {
            item: None,
            ..background_task("a1", &sub)
        };
        f.ev(updated(&task));
        f.ev(ended(&task, TaskStatus::Completed));
        let report_id = ItemId::subagent_report(RunSeq(1), &task_id("a1"));
        // The item, not yet its task's, gets a result of its own.
        f.ev(CanonicalEvent::ItemResult {
            id: sub.clone(),
            result: ok("done"),
        });
        // Then the task names it.
        f.ev(updated(&subagent("a1", &sub)));
        if completes {
            // Even one whose completion names the task.
            let mut ev = launch(&sub, "explore", background("haiku"));
            if let CanonicalEvent::ItemCompleted { item } = &mut ev
                && let ItemBody::Subagent { task, .. } = &mut item.body
            {
                *task = Some(task_id("a1"));
            }
            f.ev(ev);
        }

        // It told its own end, apart from the task and its report, as one
        // that had closed by then would have.
        let item = f.view.get(&sub);
        assert_eq!(result_of(item).unwrap().preview, "done", "{completes}");
        assert_eq!(agent_of(item).report, None, "{completes}");
        assert!(
            matches!(&item.body, ItemBody::Subagent { task: None, .. }),
            "{completes}"
        );
        assert!(
            matches!(
                &f.view.get(&report_id).body,
                ItemBody::SubagentReport { launch: None, .. }
            ),
            "{completes}: {:?}",
            f.view.get(&report_id).body
        );
        assert_eq!(reports(&f.view).len(), 1);
    }
}

/// The completed launch item `id`, which brings result `result`.
fn launch_with(id: &ItemId, result: ToolResult, agent: AgentInfo) -> CanonicalEvent {
    let mut ev = launch(id, "explore", agent);
    if let CanonicalEvent::ItemCompleted { item } = &mut ev
        && let ItemBody::Subagent { result: slot, .. } = &mut item.body
    {
        *slot = Some(result);
    }
    ev
}

#[test]
fn a_launch_named_before_it_comes_ends_as_its_report_says_whatever_it_brings() {
    for streamed in [false, true] {
        let mut f = begun();
        let sub = tool("toolu_a");
        let task = background_task("a1", &sub);
        if streamed {
            f.ev(started(&sub, ItemKind::Subagent {}, main(), None));
        }
        f.ev(updated(&task));
        f.ev(ended(&task, TaskStatus::Failed));
        let report_id = ItemId::subagent_report(RunSeq(1), &task_id("a1"));
        let at_ms = f.view.get(&report_id).at_ms;

        f.ev(launch_with(&sub, ok("own"), background("haiku")));
        let item = f.view.get(&sub);
        let result = result_of(item).unwrap();
        assert_eq!(result.outcome, ToolOutcome::Error, "{streamed}");
        assert_eq!(result.preview, "", "{streamed}");
        assert_eq!(agent_of(item).report, Some(report_id.clone()));
        assert_eq!(ended_ms(item), Some(at_ms), "{streamed}");
        assert!(f.state.open.is_empty());
        assert_eq!(reports(&f.view).len(), 1);
    }
}

#[test]
fn a_detached_launch_its_report_ends_has_ended() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(started(&sub, ItemKind::Subagent {}, main(), None));
    f.ev(CanonicalEvent::SubagentInfo {
        id: sub.clone(),
        agent: AgentInfo {
            detached: true,
            ..AgentInfo::default()
        },
    });
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    f.ev(ended(&task, TaskStatus::Completed));
    let report_id = ItemId::subagent_report(RunSeq(1), &task_id("a1"));
    let item = f.view.get(&sub);
    assert_eq!(agent_of(item).report, Some(report_id.clone()));
    assert_eq!(ended_ms(item), Some(f.view.get(&report_id).at_ms));
}

#[test]
fn a_launch_its_report_ended_takes_no_copy_of_the_reports_tape() {
    // Started before its task ended, after, or not at all before it
    // completes.
    for start in [Some(true), Some(false), None] {
        let mut f = begun();
        let sub = tool("toolu_a");
        let task = background_task("a1", &sub);
        if start == Some(true) {
            f.ev(started(&sub, ItemKind::Subagent {}, main(), None));
        }
        f.ev(updated(&task));
        f.ev(step("a1", "s1", StepKind::Read, StepState::Done));
        f.ev(ended(&task, TaskStatus::Completed));
        if start == Some(false) {
            f.ev(started(&sub, ItemKind::Subagent {}, main(), None));
        }
        f.ev(launch(&sub, "explore", background("haiku")));
        let stats = &agent_of(f.view.get(&sub)).stats;
        assert!(stats.tape.steps.is_empty(), "{start:?}: {stats:?}");
    }
}

#[test]
fn a_late_completion_of_an_interrupted_launch_keeps_its_report() {
    let mut f = begun();
    let sub = tool("toolu_a");
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    f.ev(ended(&task, TaskStatus::Failed));
    let report_id = ItemId::subagent_report(RunSeq(1), &task_id("a1"));
    f.ev(started(&sub, ItemKind::Subagent {}, main(), None));
    f.ev(turn_ended(1, 1, TurnOutcome::Interrupted {}));
    assert_eq!(f.view.get(&sub).status, ItemStatus::Interrupted);

    let mut ev = launch(&sub, "explore", background("haiku"));
    if let CanonicalEvent::ItemCompleted { item } = &mut ev {
        item.turn = Some(turn(1, 1));
    }
    f.ev(ev);
    let item = f.view.get(&sub);
    assert_eq!(item.status, ItemStatus::Complete);
    assert_eq!(result_of(item).unwrap().outcome, ToolOutcome::Error);
    assert_eq!(agent_of(item).report, Some(report_id.clone()));
    assert_eq!(ended_ms(item), Some(f.view.get(&report_id).at_ms));
}

#[test]
fn a_task_ending_while_its_launch_is_still_written_closes_it_on_completion() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(started(&sub, ItemKind::Subagent {}, main(), None));
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    f.ev(ended(&task, TaskStatus::Completed));
    assert_eq!(reports(&f.view).len(), 1);
    assert_eq!(f.view.get(&sub).status, ItemStatus::Streaming);
    assert!(!f.state.at_watermark());

    f.ev(launch(&sub, "explore", background("haiku")));
    let item = f.view.get(&sub);
    assert_eq!(item.status, ItemStatus::Complete);
    assert_eq!(result_of(item).unwrap().outcome, ToolOutcome::Success);
    assert_eq!(
        agent_of(item).report,
        Some(ItemId::subagent_report(RunSeq(1), &task_id("a1")))
    );
    assert_eq!(agent_of(item).requested_model.as_deref(), Some("haiku"));
    assert!(f.state.open.is_empty());
    assert_eq!(reports(&f.view).len(), 1);
}

#[test]
fn a_report_item_comes_only_from_the_reducer() {
    let mut f = begun();
    let id = ItemId::subagent_report(RunSeq(1), &task_id("a1"));
    let body = ItemBody::SubagentReport {
        task: task_id("a1"),
        launch: None,
        title: "forged".into(),
        model: None,
        agent_type: None,
        outcome: SubagentOutcome::Finished,
        text: None,
        stats: SubagentStats::default(),
        output_file: None,
    };
    assert!(f.ev(completed(&id, main(), None, body)).is_empty());
    assert!(
        f.ev(started(&id, ItemKind::SubagentReport {}, main(), None))
            .is_empty()
    );
    // Nor does a launch item say which report is its own.
    let sub = tool("toolu_a");
    let forged = AgentInfo {
        report: Some(id),
        ..background("haiku")
    };
    f.ev(launch(&sub, "explore", forged));
    assert_eq!(agent_of(f.view.get(&sub)).report, None);
}

#[test]
fn replay_from_any_checkpoint_agrees_with_one_fold() {
    let sub = tool("toolu_a");
    let other = tool("toolu_b");
    let task = background_task("a1", &sub);
    let second = background_task("b1", &other);
    let m = |n: u32| ItemId::message_block(RunSeq(1), "m", n);
    let events = [
        run_started(1),
        turn_started(1, 1, prompt()),
        launch(&sub, "explore", background("haiku")),
        acknowledged(&sub),
        updated(&second),
        turn_ended(1, 1, TurnOutcome::Completed {}),
        updated(&task),
        progress("a1", "Reading", 2, 200),
        step("a1", "t1", StepKind::Read, StepState::Done),
        step("a1", "t2", StepKind::Command, StepState::Running),
        CanonicalEvent::RequestOpened {
            id: request(1, "r1"),
            req: asked_for("a1", "t2"),
        },
        reported("b1", Some("early"), SubagentStats::default()),
        turn_started(1, 2, prompt()),
        completed(&m(0), main(), None, text("meanwhile")),
        step("a1", "t3", StepKind::Edit, StepState::Running),
        CanonicalEvent::RequestResolved {
            id: request(1, "r1"),
            how: Resolution::Denied {
                action: None,
                message: None,
            },
        },
        step("a1", "t2", StepKind::Command, StepState::Failed),
        ended(&task, TaskStatus::Completed),
        progress("a1", "late", 9, 900),
        ended(&second, TaskStatus::Failed),
        launch(&other, "review", background("opus")),
        completed(&m(1), main(), None, text("and on")),
        reported(
            "a1",
            Some("All done."),
            SubagentStats {
                files: vec![file("a.rs", 1, 1)],
                ..SubagentStats::default()
            },
        ),
        ended(&task, TaskStatus::Failed),
        turn_ended(1, 2, TurnOutcome::Completed {}),
        reported("a1", Some("All done, really."), SubagentStats::default()),
        run_ended(),
    ];
    assert_replays(&events);

    let mut f = Fold::new();
    for event in events {
        f.ev(event);
    }
    assert_eq!(reports(&f.view).len(), 2);
    assert!(matches!(
        &f.view
            .get(&ItemId::subagent_report(RunSeq(1), &task_id("a1")))
            .body,
        ItemBody::SubagentReport { text: Some(text), outcome: SubagentOutcome::Finished, .. }
            if text == "All done, really."
    ));
}

#[test]
fn a_launch_still_being_written_that_has_its_result_gets_no_report() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(started(&sub, ItemKind::Subagent {}, main(), None));
    f.ev(CanonicalEvent::ItemResult {
        id: sub.clone(),
        result: ok("Its report."),
    });
    // The first that is told of its task is that it ended.
    f.ev(ended(&background_task("a1", &sub), TaskStatus::Completed));
    assert!(reports(&f.view).is_empty());
    f.ev(launch(&sub, "explore", background("haiku")));
    let item = f.view.get(&sub);
    assert_eq!(result_of(item).unwrap().preview, "Its report.");
    assert_eq!(agent_of(item).report, None);
    assert!(f.state.open.is_empty());
}

/// An approval that subagent `task` asks.
pub(super) fn asked_by(task: &str) -> Request {
    let mut req = approval();
    if let Request::Approval { subagent, .. } = &mut req {
        *subagent = Some(task_id(task));
    }
    req
}

/// An approval subagent `task` asks for its step `step`.
pub(super) fn asked_for(task: &str, step: &str) -> Request {
    let mut req = asked_by(task);
    if let Request::Approval { item, .. } = &mut req {
        *item = Some(tool(step));
    }
    req
}

#[test]
fn a_reported_subagent_stays_ended_as_its_report_says() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    f.ev(progress("a1", "Reading dock.rs", 3, 300));
    f.ev(ended(&task, TaskStatus::Stopped));
    let last = f.live().task(&task_id("a1")).unwrap().clone();
    assert_eq!(last.status, TaskStatus::Stopped);
    let view = f.view.clone();

    for status in [
        TaskStatus::Completed,
        TaskStatus::Failed,
        TaskStatus::Running,
    ] {
        let mut late = TaskState {
            status,
            ..task.clone()
        };
        late.progress.activity = Some("late".into());
        late.progress.steps = Some(9);
        assert!(f.ev(updated(&late)).is_empty(), "{status:?}");
        f.ev(progress("a1", "later still", 10, 1_000));
        assert_eq!(f.live().task(&task_id("a1")), Some(&last), "{status:?}");
        assert_eq!(f.live().live_subagents().count(), 0, "{status:?}");
        let item = f.view.get(&sub);
        assert_eq!(item.subagent_phase(f.live()), Some(SubagentPhase::Stopped));
    }
    assert_eq!(f.view, view);
}

#[test]
fn an_ended_tasks_progress_is_its_last_whatever_a_later_update_tells() {
    let mut f = begun();
    let sub = tool("toolu_a");
    // In the foreground: it gets no report.
    f.ev(launch(&sub, "explore", AgentInfo::default()));
    let mut task = subagent("f1", &sub);
    task.progress.steps = Some(3);
    f.ev(updated(&task));
    f.ev(ended(&task, TaskStatus::Completed));
    task.progress.steps = Some(9);
    task.progress.activity = Some("late".into());
    f.ev(ended(&task, TaskStatus::Completed));
    let progress = &f.live().task(&task_id("f1")).unwrap().progress;
    assert_eq!(
        (progress.steps, progress.activity.as_deref()),
        (Some(3), None)
    );
    // An update that leaves the description out keeps it.
    task.description = String::new();
    f.ev(ended(&task, TaskStatus::Completed));
    assert_eq!(
        f.live().task(&task_id("f1")).unwrap().description,
        "explore"
    );
}

#[test]
fn a_late_launch_item_ends_when_its_report_did_and_names_it() {
    for streamed in [false, true] {
        let mut f = begun();
        let sub = tool("toolu_a");
        if streamed {
            f.ev(started(&sub, ItemKind::Subagent {}, main(), None));
        }
        let task = TaskState {
            description: String::new(),
            ..background_task("a1", &sub)
        };
        f.ev(updated(&task));
        f.ev(ended(&task, TaskStatus::Completed));
        let report_id = ItemId::subagent_report(RunSeq(1), &task_id("a1"));
        let (seq, at_ms) = (f.view.0[&report_id].0, f.view.get(&report_id).at_ms);
        assert_eq!(at_ms, f.at_ms_of_last());
        let reply = ItemId::message_block(RunSeq(1), "later", 0);
        f.ev(completed(&reply, main(), None, text("meanwhile")));

        let info = AgentInfo {
            model: Some("claude-haiku-5".into()),
            agent_type: Some("Explore".into()),
            ..background("haiku")
        };
        f.ev(launch(&sub, "audit auth", info));
        // It ended when its task did, not when it was told of.
        assert_eq!(ended_ms(f.view.get(&sub)), Some(at_ms), "{streamed}");
        // Its report and its task tell what it does.
        assert!(
            matches!(
                &f.view.get(&report_id).body,
                ItemBody::SubagentReport { launch: Some(l), title, model: Some(m), agent_type: Some(t), .. }
                    if *l == sub && title == "audit auth" && m == "claude-haiku-5" && t == "Explore"
            ),
            "{streamed}: {:?}",
            f.view.get(&report_id).body
        );
        assert_eq!(f.view.0[&report_id].0, seq);
        let task = f.live().task(&task_id("a1")).unwrap();
        assert_eq!(task.model.as_deref(), Some("claude-haiku-5"));
        assert_eq!(task.agent_type.as_deref(), Some("Explore"));
        assert_eq!(task.description, "audit auth");
        assert!(f.state.open.is_empty());
    }
}

#[test]
fn a_launch_still_written_names_its_task_from_the_start() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(updated(&background_task("a1", &sub)));
    f.ev(CanonicalEvent::RequestOpened {
        id: request(1, "r1"),
        req: asked_by("a1"),
    });
    f.ev(started(&sub, ItemKind::Subagent {}, main(), None));
    let item = f.view.get(&sub);
    assert!(matches!(
        &item.body,
        ItemBody::Subagent { task: Some(t), .. } if *t == task_id("a1")
    ));
    assert_eq!(
        item.subagent_phase(f.live()),
        Some(SubagentPhase::NeedsApproval)
    );
}

#[test]
fn stats_told_before_a_foreground_task_is_known_reach_its_launch_item() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", AgentInfo::default()));
    let told = SubagentStats {
        steps: Some(4),
        ..SubagentStats::default()
    };
    f.ev(reported("f1", None, told.clone()));
    let task = subagent("f1", &sub);
    f.ev(updated(&task));
    f.ev(ended(&task, TaskStatus::Completed));
    assert_eq!(*agent_of(f.view.get(&sub)).stats, told);
    f.ev(CanonicalEvent::ItemResult {
        id: sub.clone(),
        result: ok("final report"),
    });
    assert_eq!(*agent_of(f.view.get(&sub)).stats, told);
    assert!(reports(&f.view).is_empty());
    assert!(f.state.reported.is_empty());
}

#[test]
fn what_a_subagent_asked_expires_when_it_ends() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    let (own, theirs) = (request(1, "r0"), request(1, "r1"));
    f.ev(CanonicalEvent::RequestOpened {
        id: own.clone(),
        req: approval(),
    });
    f.ev(CanonicalEvent::RequestOpened {
        id: theirs.clone(),
        req: asked_by("a1"),
    });
    assert!(f.live().subagent_waits(&task_id("a1")));

    f.ev(ended(&task, TaskStatus::Stopped));
    // Only the agent's own is left to answer.
    let open: Vec<_> = f.live().open_requests.iter().map(|r| &r.id).collect();
    assert_eq!(open, [&own]);
    assert!(matches!(
        f.view.get(&ItemId::request(&theirs)).body,
        ItemBody::Request {
            resolution: Some(Resolution::Expired {}),
            ..
        }
    ));
    // The provider withdrawing it afterwards changes nothing.
    let late = f.ev(CanonicalEvent::RequestResolved {
        id: theirs,
        how: Resolution::Expired {},
    });
    assert!(late.is_empty());
}

#[test]
fn a_background_subagents_approval_leaves_the_agents_clock_running() {
    let worked = |background: bool| {
        let mut f = begun();
        let since = f.at_ms_of_last();
        let sub = tool("toolu_a");
        f.ev(launch(&sub, "explore", AgentInfo::default()));
        let task = TaskState {
            backgrounded: background,
            ..subagent("a1", &sub)
        };
        f.ev(updated(&task));
        f.ev(CanonicalEvent::RequestOpened {
            id: request(1, "r1"),
            req: asked_by("a1"),
        });
        let asked = f.at_ms_of_last();
        let reply = ItemId::message_block(RunSeq(1), "m1", 0);
        f.ev(completed(&reply, main(), None, text("meanwhile")));
        f.ev(turn_ended(1, 1, TurnOutcome::Completed {}));
        let end = f.at_ms_of_last();
        (f.live().last_worked_ms, asked - since, end - since)
    };
    // In the foreground the agent waits with it.
    let (ms, until_asked, _) = worked(false);
    assert_eq!(ms, Some(until_asked));
    let (ms, _, whole) = worked(true);
    assert_eq!(ms, Some(whole));
}

pub(super) fn step(task: &str, step: &str, kind: StepKind, state: StepState) -> CanonicalEvent {
    CanonicalEvent::TaskStep {
        task: task_id(task),
        step: tool(step),
        kind: Some(kind),
        state,
    }
}

fn tape_of<'a>(f: &'a Fold, task: &str) -> &'a StepTape {
    &f.live().task(&task_id(task)).unwrap().tape
}

#[test]
fn what_is_learned_of_an_ended_launch_item_reaches_its_report() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    f.ev(ended(&task, TaskStatus::Failed));
    let report_id = ItemId::subagent_report(RunSeq(1), &task_id("a1"));
    let seq = f.view.0[&report_id].0;
    assert!(matches!(
        &f.view.get(&report_id).body,
        ItemBody::SubagentReport { model: Some(m), output_file: None, .. } if m == "haiku"
    ));

    // The notification names the file; the model it ran is known late.
    let info = AgentInfo {
        model: Some("claude-haiku-5".into()),
        output_file: Some("/tmp/agent-7.output".into()),
        launch_ack: Some("dropped".into()),
        ..AgentInfo::default()
    };
    let told = CanonicalEvent::SubagentInfo {
        id: sub.clone(),
        agent: info,
    };
    let changes = f.ev(told.clone());
    assert_eq!(changes.len(), 1);
    assert!(matches!(
        &f.view.get(&report_id).body,
        ItemBody::SubagentReport { model: Some(m), output_file: Some(file), .. }
            if m == "claude-haiku-5" && file == "/tmp/agent-7.output"
    ));
    assert_eq!(f.view.0[&report_id].0, seq);
    let task = f.live().task(&task_id("a1")).unwrap();
    assert_eq!(task.model.as_deref(), Some("claude-haiku-5"));
    // The model it was only asked to run tells nothing more.
    assert!(f.ev(told).is_empty());
    let asked = CanonicalEvent::SubagentInfo {
        id: sub.clone(),
        agent: background("sonnet"),
    };
    assert!(f.ev(asked).is_empty());
}

#[test]
fn a_report_carries_its_launch_items_output_file() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    f.ev(acknowledged(&sub));
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    f.ev(ended(&task, TaskStatus::Completed));
    let [report] = reports(&f.view)[..] else {
        panic!("one report");
    };
    assert!(matches!(
        &report.body,
        ItemBody::SubagentReport { output_file: Some(file), .. } if file == "/tmp/agent-7.output"
    ));
}

#[test]
fn steps_are_taken_in_order_and_settled_by_name() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    // A step told as it starts and as it ends, one only once ended, and
    // two under way at once.
    assert!(
        f.ev(step("a1", "t1", StepKind::Read, StepState::Running))
            .is_empty()
    );
    f.ev(step("a1", "t1", StepKind::Read, StepState::Done));
    f.ev(step("a1", "t2", StepKind::Search, StepState::Done));
    f.ev(step("a1", "t3", StepKind::Command, StepState::Running));
    f.ev(step("a1", "t4", StepKind::Edit, StepState::Running));
    // Its end need not say again what kind it was.
    f.ev(CanonicalEvent::TaskStep {
        task: task_id("a1"),
        step: tool("t3"),
        kind: None,
        state: StepState::Failed,
    });
    let of = |kind, state| Step { kind, state };
    let tape = tape_of(&f, "a1");
    assert_eq!(
        tape.steps,
        [
            of(StepKind::Read, StepState::Done),
            of(StepKind::Search, StepState::Done),
            of(StepKind::Command, StepState::Failed),
            of(StepKind::Edit, StepState::Running),
        ]
    );
    assert_eq!(tape.total(), 4);
    assert_eq!(tape.current(), Some(3));
    let task_now = f.live().task(&task_id("a1")).unwrap();
    assert_eq!(task_now.step_count(), Some(4));
    let marks: Vec<_> = task_now.step_marks(f.live()).map(|(_, m)| m).collect();
    assert_eq!(
        marks,
        [
            StepMark::Done,
            StepMark::Done,
            StepMark::Failed,
            StepMark::Current
        ]
    );

    // An approval of its own makes the current step the one waiting.
    f.ev(CanonicalEvent::RequestOpened {
        id: request(1, "r1"),
        req: asked_by("a1"),
    });
    let task_now = f.live().task(&task_id("a1")).unwrap();
    assert_eq!(
        task_now.step_marks(f.live()).next_back(),
        Some((StepKind::Edit, StepMark::Waiting))
    );
    f.ev(CanonicalEvent::RequestResolved {
        id: request(1, "r1"),
        how: Resolution::Denied {
            action: None,
            message: None,
        },
    });
    f.ev(step("a1", "t4", StepKind::Edit, StepState::Denied));
    assert_eq!(tape_of(&f, "a1").current(), None);
    assert_eq!(tape_of(&f, "a1").steps[3].state, StepState::Denied);
    assert!(f.state.steps.is_empty());

    // An update of the task leaves its tape, and cannot bring one.
    let mut forged = task.clone();
    forged.tape.push(of(StepKind::Other, StepState::Done));
    f.ev(updated(&forged));
    assert_eq!(tape_of(&f, "a1").total(), 4);
    // A task not heard of takes no step.
    f.ev(step("zz", "t1", StepKind::Read, StepState::Done));
    assert_eq!(f.live().task(&task_id("zz")), None);
}

#[test]
fn a_tape_keeps_its_latest_steps_and_counts_them_all() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    f.ev(updated(&background_task("a1", &sub)));
    f.ev(step("a1", "first", StepKind::Command, StepState::Running));
    let kinds = [StepKind::Read, StepKind::Search, StepKind::Edit];
    for n in 0..STEP_TAPE_MAX + 5 {
        f.ev(step(
            "a1",
            &format!("t{n}"),
            kinds[n % 3],
            StepState::Running,
        ));
        f.ev(step("a1", &format!("t{n}"), kinds[n % 3], StepState::Done));
    }
    let tape = tape_of(&f, "a1");
    assert_eq!(tape.steps.len(), STEP_TAPE_MAX);
    assert_eq!(tape.total() as usize, STEP_TAPE_MAX + 6);
    assert_eq!(tape.dropped(), 6);
    assert_eq!(tape.counts.command, 1);
    assert_eq!(
        (tape.counts.read, tape.counts.search, tape.counts.edit),
        (102, 102, 101)
    );
    assert!(tape.steps.iter().all(|s| s.state == StepState::Done));
    // The end of a step the tape dropped changes nothing of it.
    let before = tape.clone();
    f.ev(step("a1", "first", StepKind::Command, StepState::Failed));
    assert_eq!(tape_of(&f, "a1"), &before);
    assert!(f.state.steps.is_empty());
}

#[test]
fn a_subagents_tape_ends_with_it_on_its_report_or_its_launch_item() {
    // In the background: on its report, and no step is taken after.
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    f.ev(step("a1", "t1", StepKind::Read, StepState::Done));
    f.ev(step("a1", "t2", StepKind::Edit, StepState::Running));
    f.ev(ended(&task, TaskStatus::Stopped));
    f.ev(step("a1", "t2", StepKind::Edit, StepState::Done));
    f.ev(step("a1", "t3", StepKind::Read, StepState::Done));
    let tape = tape_of(&f, "a1").clone();
    assert_eq!(tape.total(), 2);
    let [report] = reports(&f.view)[..] else {
        panic!("one report");
    };
    let ItemBody::SubagentReport { stats, .. } = &report.body else {
        unreachable!()
    };
    assert_eq!(stats.tape, tape);
    assert_eq!(stats.step_count(), Some(2));
    // Nothing of an ended subagent is under way.
    let marks: Vec<_> = stats.tape.marks(false, false).map(|(_, m)| m).collect();
    assert_eq!(marks, [StepMark::Done, StepMark::Done]);
    let task_now = f.live().task(&task_id("a1")).unwrap();
    assert!(
        task_now
            .step_marks(f.live())
            .all(|(_, m)| m == StepMark::Done)
    );
    assert!(f.state.steps.is_empty());

    // In the foreground: on its launch item, with its result.
    let mut f = begun();
    f.ev(launch(&sub, "explore", AgentInfo::default()));
    let task = subagent("f1", &sub);
    f.ev(updated(&task));
    f.ev(step("f1", "t1", StepKind::Command, StepState::Failed));
    f.ev(ended(&task, TaskStatus::Completed));
    f.ev(CanonicalEvent::ItemResult {
        id: sub.clone(),
        result: ok("final report"),
    });
    assert_eq!(agent_of(f.view.get(&sub)).stats.tape.total(), 1);
    assert!(reports(&f.view).is_empty());
}

#[test]
fn a_runs_end_leaves_nothing_held_for_its_subagents() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    f.ev(ended(&task, TaskStatus::Completed));
    let other = tool("toolu_b");
    f.ev(launch(&other, "audit", background("haiku")));
    f.ev(updated(&background_task("b1", &other)));
    f.ev(step("b1", "t1", StepKind::Read, StepState::Running));
    f.ev(reported("b1", Some("held"), SubagentStats::default()));
    f.ev(run_ended());
    assert!(f.state.reports.is_empty());
    assert!(f.state.reported.is_empty());
    assert!(f.state.steps.is_empty());
    assert_eq!(reports(&f.view).len(), 1);
}

#[test]
fn a_launch_item_its_task_names_after_its_report_ends_as_the_report_says() {
    for streamed in [false, true] {
        let mut f = begun();
        let sub = tool("toolu_a");
        // The task ends before it has named its launch item.
        let unnamed = TaskState {
            item: None,
            ..background_task("a1", &sub)
        };
        f.ev(updated(&unnamed));
        f.ev(ended(&unnamed, TaskStatus::Completed));
        let report_id = ItemId::subagent_report(RunSeq(1), &task_id("a1"));
        if streamed {
            f.ev(started(&sub, ItemKind::Subagent {}, main(), None));
        } else {
            f.ev(launch(&sub, "explore", background("haiku")));
        }
        assert_eq!(agent_of(f.view.get(&sub)).report, None);

        f.ev(ended(&background_task("a1", &sub), TaskStatus::Completed));
        let item = f.view.get(&sub);
        assert_eq!(agent_of(item).report, Some(report_id.clone()));
        assert_eq!(ended_ms(item), Some(f.view.get(&report_id).at_ms));
        assert!(matches!(
            &f.view.get(&report_id).body,
            ItemBody::SubagentReport { launch: Some(l), .. } if *l == sub
        ));
        assert_eq!(f.state.open.len(), usize::from(streamed));
    }
}

#[test]
fn a_launch_naming_the_model_asked_for_leaves_the_one_its_task_ran() {
    let mut f = begun();
    let sub = tool("toolu_a");
    let task = TaskState {
        model: Some("claude-haiku-5".into()),
        ..background_task("a1", &sub)
    };
    f.ev(updated(&task));
    f.ev(launch(&sub, "explore", background("haiku")));
    assert_eq!(
        f.live().task(&task_id("a1")).unwrap().model.as_deref(),
        Some("claude-haiku-5")
    );
}

#[test]
fn stats_held_are_older_than_those_told_since() {
    let mut f = begun();
    let sub = tool("toolu_a");
    let tokens = |n| SubagentStats {
        tokens: Some(n),
        ..SubagentStats::default()
    };
    f.ev(reported("f1", None, tokens(100)));
    f.ev(launch(&sub, "explore", AgentInfo::default()));
    let task = subagent("f1", &sub);
    f.ev(updated(&task));
    f.ev(reported("f1", None, tokens(200)));
    f.ev(ended(&task, TaskStatus::Completed));
    assert_eq!(agent_of(f.view.get(&sub)).stats.tokens, Some(200));
}

#[test]
fn a_report_keeps_the_tape_the_reducer_made() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    f.ev(step("a1", "t1", StepKind::Read, StepState::Done));
    f.ev(step("a1", "t2", StepKind::Edit, StepState::Done));
    f.ev(ended(&task, TaskStatus::Completed));
    let mut forged = StepTape::default();
    forged.push(Step {
        kind: StepKind::Other,
        state: StepState::Done,
    });
    f.ev(reported(
        "a1",
        Some("done"),
        SubagentStats {
            tape: forged,
            ..SubagentStats::default()
        },
    ));
    let report = f
        .view
        .get(&ItemId::subagent_report(RunSeq(1), &task_id("a1")));
    let ItemBody::SubagentReport { stats, .. } = &report.body else {
        panic!("not a report");
    };
    assert_eq!(stats.tape.total(), 2);
}

#[test]
fn a_foreground_result_before_its_tasks_end_keeps_its_tape() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", AgentInfo::default()));
    let task = subagent("f1", &sub);
    f.ev(updated(&task));
    f.ev(step("f1", "t1", StepKind::Read, StepState::Done));
    f.ev(CanonicalEvent::ItemResult {
        id: sub.clone(),
        result: ToolResult {
            outcome: ToolOutcome::Error,
            ..ok("overloaded")
        },
    });
    f.ev(ended(&task, TaskStatus::Failed));
    assert_eq!(agent_of(f.view.get(&sub)).stats.tape.total(), 1);
}

#[test]
fn stats_of_a_launch_with_no_task_told_reach_it_with_its_result() {
    let mut f = begun();
    let sub = tool("toolu_a");
    let body = ItemBody::Subagent {
        task: Some(task_id("f1")),
        description: "explore".into(),
        prompt: "go".into(),
        result: None,
        ended_ms: None,
        agent: AgentInfo::default(),
    };
    f.ev(completed(&sub, main(), None, body));
    let told = SubagentStats {
        tokens: Some(7),
        ..SubagentStats::default()
    };
    f.ev(reported("f1", None, told.clone()));
    f.ev(CanonicalEvent::ItemResult {
        id: sub.clone(),
        result: ok("final report"),
    });
    assert_eq!(*agent_of(f.view.get(&sub)).stats, told);
    assert!(f.state.reported.is_empty());
}

#[test]
fn a_reported_task_stays_the_background_subagent_it_was() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    f.ev(ended(&task, TaskStatus::Completed));
    f.ev(updated(&TaskState {
        kind: TaskKind::Bash,
        backgrounded: false,
        ..task.clone()
    }));
    let now = f.live().task(&task_id("a1")).unwrap();
    assert_eq!(now.kind, TaskKind::Subagent);
    assert!(now.backgrounded);
}

#[test]
fn the_step_an_approval_names_is_the_one_waiting() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    f.ev(updated(&background_task("a1", &sub)));
    // Three steps side by side; the first one asks.
    f.ev(step("a1", "t1", StepKind::Command, StepState::Running));
    f.ev(step("a1", "t2", StepKind::Edit, StepState::Running));
    f.ev(step("a1", "t3", StepKind::Read, StepState::Running));
    f.ev(CanonicalEvent::RequestOpened {
        id: request(1, "r1"),
        req: asked_for("a1", "t1"),
    });
    let marks = |f: &Fold| -> Vec<StepMark> {
        let task = f.live().task(&task_id("a1")).unwrap();
        task.step_marks(f.live()).map(|(_, m)| m).collect()
    };
    assert_eq!(tape_of(&f, "a1").steps[0].state, StepState::Waiting);
    assert_eq!(
        marks(&f),
        [StepMark::Waiting, StepMark::Current, StepMark::Current]
    );
    assert_eq!(tape_of(&f, "a1").current(), Some(2));

    // An approval that comes before its step holds it from its start.
    f.ev(CanonicalEvent::RequestOpened {
        id: request(1, "r2"),
        req: asked_for("a1", "t4"),
    });
    f.ev(step("a1", "t4", StepKind::Command, StepState::Running));
    assert_eq!(tape_of(&f, "a1").steps[3].state, StepState::Waiting);

    // Allowed, it is under way again.
    f.ev(CanonicalEvent::RequestResolved {
        id: request(1, "r1"),
        how: Resolution::Approved {
            action: None,
            always: false,
            rules: Vec::new(),
        },
    });
    assert_eq!(tape_of(&f, "a1").steps[0].state, StepState::Running);
    // Denied, it stays so whatever its result tells of it.
    f.ev(CanonicalEvent::RequestResolved {
        id: request(1, "r2"),
        how: Resolution::Denied {
            action: None,
            message: None,
        },
    });
    assert_eq!(tape_of(&f, "a1").steps[3].state, StepState::Denied);
    f.ev(step("a1", "t4", StepKind::Command, StepState::Failed));
    assert_eq!(tape_of(&f, "a1").steps[3].state, StepState::Denied);
    assert_eq!(
        marks(&f),
        [
            StepMark::Current,
            StepMark::Current,
            StepMark::Current,
            StepMark::Failed
        ]
    );
    assert_eq!(f.state.steps[&task_id("a1")].len(), 3);
    assert_eq!(tape_of(&f, "a1").total(), 4);
}

#[test]
fn a_step_told_its_kind_late_counts_as_that_kind_though_no_longer_kept() {
    let mut f = begun();
    let sub = tool("toolu_a");
    f.ev(launch(&sub, "explore", background("haiku")));
    f.ev(updated(&background_task("a1", &sub)));
    f.ev(CanonicalEvent::TaskStep {
        task: task_id("a1"),
        step: tool("first"),
        kind: None,
        state: StepState::Running,
    });
    for n in 0..STEP_TAPE_MAX {
        f.ev(step(
            "a1",
            &format!("t{n}"),
            StepKind::Read,
            StepState::Done,
        ));
    }
    assert_eq!(tape_of(&f, "a1").counts.other, 1);
    f.ev(step("a1", "first", StepKind::Edit, StepState::Done));
    let tape = tape_of(&f, "a1");
    assert_eq!((tape.counts.other, tape.counts.edit), (0, 1));
    assert_eq!(tape.total() as usize, STEP_TAPE_MAX + 1);
    assert_eq!(tape.steps.len(), STEP_TAPE_MAX);
}

#[test]
fn an_ended_task_keeps_its_latest_steps_and_what_tells_its_end_keeps_them_all() {
    let many = STEP_TAPE_ENDED_MAX + 8;
    let take = |f: &mut Fold, task: &str| {
        for n in 0..many {
            f.ev(step(
                task,
                &format!("t{n}"),
                StepKind::Read,
                StepState::Done,
            ));
        }
    };
    let kept = |f: &Fold, task: &str| {
        let tape = tape_of(f, task);
        (tape.steps.len(), tape.total() as usize)
    };
    let sub = tool("toolu_a");

    // In the background: its report keeps them.
    let mut f = begun();
    f.ev(launch(&sub, "explore", background("haiku")));
    let task = background_task("a1", &sub);
    f.ev(updated(&task));
    take(&mut f, "a1");
    // Its own count tells more than a tape that began late.
    f.ev(progress("a1", "Reading", 90, 900));
    assert_eq!(
        f.live().task(&task_id("a1")).unwrap().step_count(),
        Some(90)
    );
    f.ev(ended(&task, TaskStatus::Completed));
    assert_eq!(kept(&f, "a1"), (STEP_TAPE_ENDED_MAX, many));
    let [report] = reports(&f.view)[..] else {
        panic!("one report");
    };
    let ItemBody::SubagentReport { stats, .. } = &report.body else {
        unreachable!()
    };
    assert_eq!(stats.tape.steps.len(), many);
    assert_eq!(stats.step_count(), Some(90));

    // In the foreground: its launch item does, however often its end
    // is told.
    let mut f = begun();
    f.ev(launch(&sub, "explore", AgentInfo::default()));
    let task = subagent("f1", &sub);
    f.ev(updated(&task));
    take(&mut f, "f1");
    f.ev(ended(&task, TaskStatus::Completed));
    f.ev(ended(&task, TaskStatus::Completed));
    assert_eq!(kept(&f, "f1"), (STEP_TAPE_ENDED_MAX, many));
    assert_eq!(agent_of(f.view.get(&sub)).stats.tape.steps.len(), many);

    // Stopped by its run's end, which makes no report: its launch item.
    let mut f = begun();
    f.ev(launch(&sub, "explore", background("haiku")));
    f.ev(acknowledged(&sub));
    f.ev(updated(&background_task("a1", &sub)));
    take(&mut f, "a1");
    f.ev(run_ended());
    assert_eq!(kept(&f, "a1"), (STEP_TAPE_ENDED_MAX, many));
    assert_eq!(agent_of(f.view.get(&sub)).stats.tape.steps.len(), many);
    assert!(reports(&f.view).is_empty());
}

#[test]
fn what_a_foreground_task_came_to_reaches_a_launch_item_that_comes_after_its_end() {
    let mut f = begun();
    let sub = tool("toolu_a");
    let task = subagent("f1", &sub);
    f.ev(updated(&task));
    f.ev(step("f1", "t1", StepKind::Read, StepState::Done));
    let told = SubagentStats {
        tokens: Some(7),
        ..SubagentStats::default()
    };
    f.ev(reported("f1", None, told));
    f.ev(ended(&task, TaskStatus::Completed));
    f.ev(launch(&sub, "explore", AgentInfo::default()));
    let stats = &agent_of(f.view.get(&sub)).stats;
    assert_eq!(stats.tokens, Some(7));
    assert_eq!(stats.tape.total(), 1);
    assert!(f.state.reported.is_empty());
    assert!(reports(&f.view).is_empty());
}
