//! Decodes every recorded Claude Code stdout and every fake-claude scenario
//! into committed snapshots, then folds the events through the reducer.
//!
//! See `chasm_fake::golden` for the snapshots' format and `CHASM_BLESS`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use chasm_claude::Mapper;
use chasm_claude::protocol::user_message;
use chasm_fake::golden::{self, At, Decoded, Run, at_label, check_run, reduce, reduce_with};
use chasm_model::{
    CanonicalEvent, Item, ItemBody, ItemId, PromptContent, RunOutcome, RunSeq, ScopeId, StepKind,
    SubagentOutcome, TaskKind, TaskStatus, ToolOutcome,
};
use chasm_run::lines::{LineSplitter, Record};

fn manifest() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// Splits raw `stdout` into [`Run`] evidence, fed `chunk` bytes at a time,
/// ending as `ended`.
fn run_of_stdout(stdout: &[u8], ended: &RunOutcome, chunk: usize) -> Run {
    let mut splitter = LineSplitter::default();
    let mut evidence = Vec::new();
    let mut record = |offset, record: Record<'_>| {
        let Record::Line(bytes) = record else {
            panic!("a fixture line over the limit at {offset}");
        };
        evidence.push((
            At::Out {
                offset,
                len: bytes.len() as u64,
            },
            bytes.to_vec(),
        ));
    };
    for part in stdout.chunks(chunk.max(1)) {
        splitter.push(part, &mut record);
    }
    if let Some((offset, tail)) = splitter.tail() {
        record(offset, tail);
    }
    Run {
        evidence,
        ended: ended.clone(),
        end_ms: Some(stdout.len() as i64),
    }
}

/// Decodes `stdout` as run `run`, fed `chunk` bytes at a time, ending as
/// `ended`. Each line's time is its offset, so item times show which line
/// they came from.
fn decode(run: RunSeq, stdout: &[u8], ended: &RunOutcome, chunk: usize) -> Decoded {
    golden::decode(Mapper::new(run), &run_of_stdout(stdout, ended, chunk))
}

/// How a recorded run ended: Claude Code exits 0 once its input closes.
const EXITED: RunOutcome = RunOutcome::Exited {
    status: Some(0),
    signal: None,
};

/// Checks one input and writes or compares its snapshots at `golden`.
fn check(name: &str, stdout: &[u8], ended: &RunOutcome, golden: &Path) {
    let run = run_of_stdout(stdout, ended, usize::MAX);
    check_run(name, &run, golden, Mapper::new, |decoded| {
        let one_byte = decode(RunSeq(1), stdout, ended, 1);
        assert_eq!(
            format!("{one_byte:?}"),
            format!("{decoded:?}"),
            "{name}: one-byte chunks differ"
        );
        for (at, event) in decoded {
            // Only output that isn't stream-json at all, kept as its text.
            if let CanonicalEvent::Raw { json, .. } = event {
                assert!(
                    json.0.get().starts_with('"'),
                    "{name}: known frame at {} kept raw: {}",
                    at_label(*at),
                    json.0.get()
                );
            }
        }
    });
}

fn stdout_captures(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            stdout_captures(&path, out);
        } else if path.to_str().unwrap().ends_with("stdout.jsonl") {
            out.push(path);
        }
    }
}

#[test]
fn real_claude_captures() {
    let root = manifest().join("fixtures");
    let mut paths = Vec::new();
    stdout_captures(&root, &mut paths);
    paths.sort();
    assert!(paths.len() >= 20, "found {} captures", paths.len());
    for path in paths {
        let rel = path
            .strip_prefix(&root)
            .unwrap()
            .to_str()
            .unwrap()
            .replace('\\', "/");
        let rel = rel
            .trim_end_matches(".jsonl")
            .trim_end_matches("stdout")
            .trim_end_matches('.');
        let rel = if rel.ends_with('/') {
            format!("{rel}stdout")
        } else {
            rel.to_owned()
        };
        let golden = manifest().join("tests/golden").join(&rel);
        check(&rel, &fs::read(&path).unwrap(), &EXITED, &golden);
    }
}

/// The stdout a fake-claude script prints, as the bytes it would write.
fn script_stdout(script: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for line in script.lines() {
        if line.is_empty() || line.starts_with(">>> ") {
            continue;
        }
        if let Some(directive) = line.strip_prefix("### ") {
            let (name, rest) = directive.split_once(' ').unwrap_or((directive, ""));
            match name {
                "split" => {
                    let (_, json) = rest.split_once(' ').expect("split offsets and json");
                    out.extend_from_slice(json.as_bytes());
                    out.push(b'\n');
                }
                "raw" => {
                    let text: String = serde_json::from_str(rest).expect("raw takes a JSON string");
                    out.extend_from_slice(text.as_bytes());
                }
                "big" => panic!("scripts with `big` records aren't decoded here"),
                _ => {}
            }
        } else if !line.starts_with('#') {
            out.extend_from_slice(line.as_bytes());
            out.push(b'\n');
        }
    }
    out
}

/// Each fake-claude script's stdout, and how the script ends the run.
fn scenario_scripts() -> Vec<(String, Vec<u8>, RunOutcome)> {
    let root = chasm_fake::claude::dir("");
    let mut scripts = Vec::new();
    for scenario in fs::read_dir(&root).unwrap() {
        let scenario = scenario.unwrap().path();
        for script in fs::read_dir(&scenario).unwrap() {
            let script = script.unwrap().path();
            let rel = script
                .strip_prefix(&root)
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/");
            let text = fs::read_to_string(&script).unwrap();
            let ended = if text.lines().any(|line| line == "### kill") {
                RunOutcome::Exited {
                    status: None,
                    signal: Some(9),
                }
            } else {
                EXITED
            };
            scripts.push((rel, script_stdout(&text), ended));
        }
    }
    scripts.sort_by(|a, b| a.0.cmp(&b.0));
    scripts
}

#[test]
fn fake_claude_scenarios() {
    let scripts = scenario_scripts();
    assert!(scripts.len() >= 6, "found {} scripts", scripts.len());
    for (rel, stdout, ended) in scripts {
        let golden = manifest().join("tests/golden/fake").join(&rel);
        check(&rel, &stdout, &ended, &golden);
    }
}

/// A resumed session's runs fold into one transcript without reusing an
/// item ID, each prompt in its own run's turn.
#[test]
fn resumed_runs_share_a_session() {
    let fixtures = manifest().join("fixtures/claude/2.1.325/resume");
    let capture = |name: &str| (fs::read(fixtures.join(name)).unwrap(), EXITED);
    let scripts = scenario_scripts();
    let script = |name: &str| {
        let (_, stdout, ended) = scripts.iter().find(|(rel, ..)| rel == name).unwrap();
        (stdout.clone(), ended.clone())
    };
    for (first, resumed) in [
        (
            capture("exp1-run1.stdout.jsonl"),
            capture("exp1-resume.stdout.jsonl"),
        ),
        (
            capture("exp2-create.stdout.jsonl"),
            capture("exp2a-resume.stdout.jsonl"),
        ),
        (
            capture("exp2-create.stdout.jsonl"),
            capture("exp2b-resume.stdout.jsonl"),
        ),
        (script("resume/script-0"), script("resume/script-1")),
    ] {
        let one = decode(RunSeq(1), &first.0, &first.1, usize::MAX);
        let two = decode(RunSeq(2), &resumed.0, &resumed.1, usize::MAX);
        let (items, _) = reduce(&[(RunSeq(1), &one), (RunSeq(2), &two)]);
        let prompts: Vec<_> = items
            .iter()
            .filter(|item| item.id.to_string().starts_with("user:"))
            .map(|item| item.turn.map(|turn| turn.run))
            .collect();
        assert_eq!(prompts, [Some(RunSeq(1)), Some(RunSeq(2))]);
    }
}

/// Frames of a background subagent out of order: the launch's
/// acknowledgement after the subagent's end, and its notification before
/// its terminal update. It still leaves one report, holding its report,
/// and the acknowledgement is never the launch item's result.
#[test]
fn a_background_subagent_s_frames_out_of_order_leave_one_report() {
    let path = manifest().join("fixtures/claude/2.1.325/stdio/agent-background.stdout.jsonl");
    let text = fs::read_to_string(path).unwrap();
    let mut lines: Vec<&str> = text.lines().collect();
    let find = |lines: &[&str], pred: &dyn Fn(&serde_json::Value) -> bool| {
        (lines.iter())
            .position(|l| pred(&serde_json::from_str(l).unwrap()))
            .unwrap()
    };
    let ack = find(&lines, &|f| {
        f["tool_use_result"]["status"] == "async_launched"
    });
    let ack = lines.remove(ack);
    let notified = find(&lines, &|f| {
        f["subtype"] == "task_notification" && f["usage"].is_object()
    });
    let updated = find(&lines, &|f| {
        f["subtype"] == "task_updated" && f["patch"]["status"] == "completed"
    });
    lines.swap(notified, updated);
    lines.insert(notified.max(updated) + 1, ack);
    let stdout = (lines.join("\n") + "\n").into_bytes();

    let run = RunSeq(1);
    let decoded = decode(run, &stdout, &EXITED, usize::MAX);
    let (items, _) = reduce(&[(run, &decoded)]);
    let reports: Vec<_> = (items.iter())
        .filter_map(|i| match &i.body {
            chasm_model::ItemBody::SubagentReport { text, model, .. } => Some((text, model)),
            _ => None,
        })
        .collect();
    assert_eq!(reports.len(), 1);
    let (report, model) = reports[0];
    assert!(report.as_deref().unwrap().starts_with("- **a.txt:**"));
    // The late acknowledgement still names the model it resolved to.
    assert_eq!(model.as_deref(), Some("claude-haiku-5-5"));
    let result = (items.iter())
        .find_map(|i| match &i.body {
            chasm_model::ItemBody::Subagent { result, .. } => result.as_ref(),
            _ => None,
        })
        .unwrap();
    assert_eq!(result.preview, "");
}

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
    let decoded = decode(run, &stdout, &EXITED, usize::MAX);
    for (_, event) in &decoded {
        if let CanonicalEvent::ItemResult { id, result } = event {
            assert!(
                !result.preview.starts_with("Async agent launched"),
                "{id}: the launch acknowledgement is not a result"
            );
        }
    }
    let mut seen_working = Vec::new();
    // What the live task tells while the subagent works.
    let (items, _) = reduce_with(&[(run, &decoded)], |state| {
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
    });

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
            i.scope == ScopeId::Agent { task: task.clone() }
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
