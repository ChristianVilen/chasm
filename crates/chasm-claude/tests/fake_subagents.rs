//! fake-claude's background subagents, read by the mapper and folded
//! through the reducer as chasmd would: what the live task shows while
//! a subagent works, and the report it leaves.

use std::io::Write;
use std::process::{Command, Stdio};

use chasm_claude::Mapper;
use chasm_claude_rpc::protocol::user_message;
use chasm_model::reducer::{Evidence, ItemChange, State};
use chasm_model::{
    CanonicalEvent, Item, ItemBody, ItemId, PromptContent, RunSeq, SpoolFile, SpoolPos, StepKind,
    SubagentOutcome, TaskKind, TaskStatus, ToolOutcome,
};

/// Runs fake-claude in respond mode on `prompt`, closes its input, and
/// returns its whole stdout once it exits: it stays until its subagents
/// have ended.
fn respond(prompt: &str) -> Vec<u8> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("script-default"), "### respond\n").unwrap();
    let mut child = Command::new(chasm_fake::claude::fake_claude())
        .env("FAKE_CLAUDE_DIR", dir.path())
        .env_remove("CLAUDE_CONFIG_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let line = user_message(&[PromptContent::Text(prompt.into())], Some("p-1"));
    child
        .stdin
        .take()
        .unwrap()
        .write_all(line.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    out.stdout
}

#[test]
fn a_background_subagent_shows_its_progress_then_leaves_one_report() {
    let stdout = respond("agents 0 general-purpose:sonnet Explore:haiku:fail");
    let run = RunSeq(1);
    let mut mapper = Mapper::new(run);
    let mut state = State::default();
    let mut items: Vec<Item> = Vec::new();
    let mut seen_working = Vec::new();
    let mut offset = 0u64;
    for line in stdout.split_inclusive(|b| *b == b'\n') {
        let ev = Evidence {
            pos: SpoolPos {
                run,
                file: SpoolFile::Out,
                offset,
                len: line.len() as u64,
            },
            at_ms: offset as i64,
        };
        for event in mapper.line(offset, line, offset as i64) {
            if let CanonicalEvent::ItemResult { id, result } = &event {
                assert!(
                    !result.preview.starts_with("Async agent launched"),
                    "{id}: the launch acknowledgement is not a result"
                );
            }
            for change in state.apply(&ev, event) {
                if let ItemChange::Upsert { item, .. } = change {
                    match items.iter_mut().find(|i| i.id == item.id) {
                        Some(slot) => *slot = item,
                        None => items.push(item),
                    }
                }
            }
        }
        offset += line.len() as u64;
        // What the live task tells while the subagent works.
        for task in &state.live().tasks {
            if task.kind == TaskKind::Subagent
                && task.status == TaskStatus::Running
                && let Some(activity) = &task.progress.activity
            {
                seen_working.push((
                    task.id.clone(),
                    activity.clone(),
                    task.progress.tool.clone(),
                    task.progress.steps,
                    task.model.clone(),
                    task.agent_type.clone(),
                    task.tape.counts.of(StepKind::Read),
                ));
            }
        }
    }

    let launches: Vec<&Item> = (items.iter())
        .filter(|i| matches!(i.body, ItemBody::Subagent { .. }))
        .collect();
    let reports: Vec<&Item> = (items.iter())
        .filter(|i| matches!(i.body, ItemBody::SubagentReport { .. }))
        .collect();
    assert_eq!(launches.len(), 2);
    assert_eq!(reports.len(), 2, "one report per background subagent");

    let task_of = |launch: &Item| match &launch.body {
        ItemBody::Subagent {
            task: Some(task),
            agent,
            result,
            ..
        } => {
            assert!(agent.background);
            let ack = agent.launch_ack.as_deref().unwrap_or_default();
            assert!(ack.starts_with("Async agent launched successfully."));
            assert!(agent.agent_id.is_some());
            // The launch ends as its task did, with no text of its own.
            assert_eq!(result.as_ref().unwrap().preview, "");
            (task.clone(), agent.clone())
        }
        body => panic!("{body:?}"),
    };
    let report_of = |task| {
        let id = ItemId::subagent_report(run, task);
        let report = reports.iter().find(|r| r.id == id).expect("its report");
        match &report.body {
            ItemBody::SubagentReport {
                outcome,
                text,
                stats,
                model,
                agent_type,
                output_file,
                ..
            } => (
                *outcome,
                text.clone(),
                stats.clone(),
                model.clone(),
                agent_type.clone(),
                output_file.clone(),
            ),
            body => panic!("{body:?}"),
        }
    };

    // The one that works: its live task told what it was doing, and its
    // report holds what its last message said.
    let (task, agent) = task_of(launches[0]);
    assert_eq!(agent.requested_model.as_deref(), Some("sonnet"));
    assert_eq!(agent.model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(agent.agent_type.as_deref(), Some("general-purpose"));
    let working: Vec<_> = seen_working.iter().filter(|w| w.0 == task).collect();
    let (_, activity, tool, steps, model, agent_type, reads) = working[0];
    assert!(activity.starts_with("Reading"), "{activity}");
    assert_eq!(tool.as_deref(), Some("Read"));
    assert_eq!(*steps, Some(1));
    assert_eq!(model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(agent_type.as_deref(), Some("general-purpose"));
    assert_eq!(*reads, 1);
    assert!(working.iter().any(|w| w.3 == Some(2)), "{working:?}");
    let (outcome, text, stats, model, agent_type, output_file) = report_of(&task);
    assert_eq!(outcome, SubagentOutcome::Finished);
    let last = (items.iter().rev())
        .find(|i| {
            i.scope == chasm_model::ScopeId::Agent { task: task.clone() }
                && matches!(i.body, ItemBody::AssistantText { .. })
        })
        .unwrap();
    let ItemBody::AssistantText { text: said, .. } = &last.body else {
        unreachable!()
    };
    assert_eq!(text.as_deref(), Some(said.as_str()));
    assert_eq!(stats.steps, Some(2));
    assert_eq!(stats.step_count(), Some(2));
    assert!(stats.tokens.is_some() && stats.duration_ms.is_some());
    assert_eq!(model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(agent_type.as_deref(), Some("general-purpose"));
    assert_eq!(output_file, agent.output_file);

    // The one that fails: its report is the error.
    let (task, _) = task_of(launches[1]);
    let (outcome, text, ..) = report_of(&task);
    assert_eq!(outcome, SubagentOutcome::Failed);
    assert!(text.unwrap().starts_with("Agent terminated early"));
    let ItemBody::Subagent { result, .. } = &launches[1].body else {
        unreachable!()
    };
    assert_eq!(result.as_ref().unwrap().outcome, ToolOutcome::Error);
}
