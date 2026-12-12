//! Decodes every recorded Claude Code stdout and every fake-claude scenario
//! into committed snapshots, then folds the events through the reducer.
//!
//! Each input has two snapshots under `tests/golden/`: `.events.jsonl`, one
//! event per line with the spool position it came from, and `.items.jsonl`,
//! the transcript the reducer builds from them. Run with `CHASM_BLESS=1` to
//! rewrite them.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use chasm_claude::Mapper;
use chasm_fake::golden::snapshot;
use chasm_model::reducer::{Evidence, ItemChange, State};
use chasm_model::{CanonicalEvent, Item, LiveState, RunOutcome, RunSeq, SpoolFile, SpoolPos};
use chasm_run::lines::{LineSplitter, Record};
use serde_json::json;

/// Where an event came from: a stdout line, or the run's exit.
#[derive(Clone, Copy, Debug, PartialEq)]
enum At {
    Out { offset: u64, len: u64 },
    End,
}

type Decoded = Vec<(At, CanonicalEvent)>;

fn manifest() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// Decodes `stdout` as run `run`, fed `chunk` bytes at a time, ending as
/// `ended`. Each line's time is its offset, so item times show which line
/// they came from.
fn decode(run: RunSeq, stdout: &[u8], ended: &RunOutcome, chunk: usize) -> Decoded {
    let mut mapper = Mapper::new(run);
    let mut splitter = LineSplitter::default();
    let mut out = Vec::new();
    let mut line = |mapper: &mut Mapper, offset: u64, line: &[u8]| {
        let at = At::Out {
            offset,
            len: line.len() as u64,
        };
        for event in mapper.line(offset, line, offset as i64) {
            out.push((at, event));
        }
    };
    for part in stdout.chunks(chunk.max(1)) {
        splitter.push(part, |offset, record| {
            let Record::Line(bytes) = record else {
                panic!("a fixture line over the limit at {offset}");
            };
            line(&mut mapper, offset, bytes)
        });
    }
    let (offset, tail) = match splitter.tail() {
        Some((offset, Record::Line(tail))) => (offset, tail.to_vec()),
        Some((offset, _)) => panic!("a fixture line over the limit at {offset}"),
        None => (splitter.next(), Vec::new()),
    };
    line(&mut mapper, offset, &tail);
    for event in mapper.end(ended.clone()) {
        out.push((At::End, event));
    }
    out
}

fn evidence(run: RunSeq, at: At, end_ms: i64) -> Evidence {
    match at {
        At::Out { offset, len } => Evidence {
            pos: SpoolPos {
                run,
                file: SpoolFile::Out,
                offset,
                len,
            },
            at_ms: offset as i64,
        },
        At::End => Evidence {
            pos: SpoolPos {
                run,
                file: SpoolFile::Life,
                offset: 0,
                len: 0,
            },
            at_ms: end_ms,
        },
    }
}

/// Folds runs of one session through the reducer and returns each item in
/// its final form, by seq, and the live state at the end. Panics if an ID
/// gets a second seq: item IDs are unique within a session.
fn reduce(runs: &[(RunSeq, &[u8], &Decoded)]) -> (Vec<Item>, LiveState) {
    let mut state = State::default();
    let mut items = BTreeMap::new();
    let mut seqs = BTreeMap::new();
    for (run, stdout, decoded) in runs {
        assert!(
            matches!(
                decoded.first(),
                Some((_, CanonicalEvent::RunStarted { .. }))
            ),
            "a run's first event starts it"
        );
        for (at, event) in decoded.iter().cloned() {
            for change in state.apply(&evidence(*run, at, stdout.len() as i64), event) {
                if let ItemChange::Upsert { seq, item } = change {
                    let first = *seqs.entry(item.id.clone()).or_insert(seq);
                    assert_eq!(first, seq, "{} has two seqs", item.id);
                    items.insert(seq, item);
                }
            }
        }
    }
    (items.into_values().collect(), state.live().clone())
}

fn at_label(at: At) -> String {
    match at {
        At::Out { offset, .. } => format!("out:{offset}"),
        At::End => "end".to_owned(),
    }
}

/// How a recorded run ended: Claude Code exits 0 once its input closes.
const EXITED: RunOutcome = RunOutcome::Exited {
    status: Some(0),
    signal: None,
};

/// Checks one input and writes or compares its snapshots at `golden`.
fn check(name: &str, stdout: &[u8], ended: &RunOutcome, golden: &Path) {
    let run = RunSeq(1);
    let decode = |chunk| decode(run, stdout, ended, chunk);
    let decoded = decode(usize::MAX);
    let lines = |decoded: &Decoded| -> Vec<String> {
        decoded
            .iter()
            .map(|(at, event)| format!("{at:?} {}", serde_json::to_string(event).unwrap()))
            .collect()
    };
    assert_eq!(
        lines(&decode(usize::MAX)),
        lines(&decoded),
        "{name}: decodes differ"
    );
    assert_eq!(
        lines(&decode(1)),
        lines(&decoded),
        "{name}: one-byte chunks differ"
    );
    for (at, event) in &decoded {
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
    snapshot(
        &golden.with_extension("events.jsonl"),
        decoded
            .iter()
            .map(|(at, event)| json!({"at": at_label(*at), "event": event})),
    );
    // The transcript, then the live state the run left.
    let (items, live) = reduce(&[(run, stdout, &decoded)]);
    snapshot(
        &golden.with_extension("items.jsonl"),
        items
            .iter()
            .map(|item| serde_json::to_value(item).unwrap())
            .chain([json!({"live": live})]),
    );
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
        let rel = path.strip_prefix(&root).unwrap().to_str().unwrap();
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
                .to_owned();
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
        let (items, _) = reduce(&[(RunSeq(1), &first.0, &one), (RunSeq(2), &resumed.0, &two)]);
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
    let (items, _) = reduce(&[(run, &stdout, &decoded)]);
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
