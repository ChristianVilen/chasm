//! The golden tests' harness: decodes a script, or a recording, with an
//! adapter's mapper into committed snapshots and folds the events through
//! the reducer.
//!
//! A script's `in` lines are the client's writes and its `out` lines the
//! agent's stdout, in order, as the shim would have observed them. Each
//! input has two snapshots under the adapter's `tests/golden/`:
//! `.events.jsonl`, one event per line with the evidence it came from
//! (`out:<offset>`, `in:<write>` or `end`), and `.items.jsonl`, the
//! transcript the reducer builds from them, then the live state. Run with
//! `CHASM_BLESS=1` to rewrite them.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use chasm_model::reducer::{Evidence, ItemChange, State};
use chasm_model::{
    CanonicalEvent, Item, ItemBody, LiveState, Request, Resolution, RunEvidence, RunMapper,
    RunOutcome, RunSeq, SpoolFile, SpoolPos, ToolKind, ToolOutcome, TurnOutcome,
};
use serde_json::{Value, json};

use crate::scenario::{self, Scenarios, Step};

/// Where an event came from: a stdout line, a write to stdin, or the run's
/// end.
#[derive(Clone, Copy, Debug)]
pub enum At {
    Out { offset: u64, len: u64 },
    In { write: u64 },
    End,
}

pub type Decoded = Vec<(At, CanonicalEvent)>;

/// What one scenario decodes to, folded with the runs before it.
pub struct Played {
    pub events: Vec<CanonicalEvent>,
    pub items: Vec<Item>,
    pub live: LiveState,
}

pub fn play(scripts: &[String], decode: impl Fn(RunSeq, &Run) -> Decoded) -> Played {
    let decoded: Vec<Decoded> = scripts
        .iter()
        .enumerate()
        .map(|(n, script)| decode(RunSeq(n as u32 + 1), &run_of(script)))
        .collect();
    let runs: Vec<_> = decoded
        .iter()
        .enumerate()
        .map(|(n, d)| (RunSeq(n as u32 + 1), d))
        .collect();
    let (items, live) = reduce(&runs);
    Played {
        events: decoded.into_iter().flatten().map(|(_, e)| e).collect(),
        items,
        live,
    }
}

impl Played {
    pub fn turn_ends(&self) -> Vec<TurnOutcome> {
        self.events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::TurnEnded { outcome, .. } => Some(outcome.clone()),
                _ => None,
            })
            .collect()
    }

    pub fn requests(&self) -> Vec<&Request> {
        self.events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::RequestOpened { req, .. } => Some(req),
                _ => None,
            })
            .collect()
    }

    pub fn resolutions(&self) -> Vec<&Resolution> {
        self.events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::RequestResolved { how, .. } => Some(how),
                _ => None,
            })
            .collect()
    }

    pub fn tools(&self) -> Vec<(ToolKind, &str, &Value, Option<ToolOutcome>)> {
        self.items
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::ToolCall {
                    tool,
                    name,
                    input,
                    result,
                    ..
                } => Some((
                    *tool,
                    name.as_str(),
                    input,
                    result.as_ref().map(|r| r.outcome),
                )),
                _ => None,
            })
            .collect()
    }

    pub fn texts(&self) -> Vec<&str> {
        self.items
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::AssistantText { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    pub fn sessions(&self) -> Vec<&str> {
        self.events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::RunStarted {
                    provider_session: Some(s),
                    ..
                } => Some(s.as_str()),
                _ => None,
            })
            .collect()
    }
}

/// One run's evidence and how it ended.
///
/// When `end_ms` is `Some`, [`check_run`] times `At::End` at that offset;
/// otherwise at the run's last stdout event's offset.
pub struct Run {
    pub evidence: Vec<(At, Vec<u8>)>,
    pub ended: RunOutcome,
    pub end_ms: Option<i64>,
}

/// A script as the evidence of one run: each message as one line, as it
/// was written or printed.
pub fn run_of(script: &str) -> Run {
    let mut evidence = Vec::new();
    let (mut offset, mut writes) = (0, 0);
    let mut ended = RunOutcome::Exited {
        status: Some(0),
        signal: None,
    };
    for step in scenario::parse(script).unwrap() {
        let mut out = |line: String| {
            let line = format!("{line}\n").into_bytes();
            let len = line.len() as u64;
            evidence.push((At::Out { offset, len }, line));
            offset += len;
        };
        match step {
            Step::Expect { msg, .. } => {
                writes += 1;
                evidence.push((At::In { write: writes }, format!("{msg}\n").into_bytes()));
            }
            Step::Emit(msg) => out(msg.to_string()),
            Step::EmitRaw(text) => out(text),
            Step::Sleep(_) | Step::Wait(_) => {}
            Step::Exit(code) => {
                ended = RunOutcome::Exited {
                    status: Some(code),
                    signal: None,
                };
                break;
            }
            Step::Kill => {
                ended = RunOutcome::Exited {
                    status: None,
                    signal: Some(9),
                };
                break;
            }
        }
    }
    Run {
        evidence,
        ended,
        end_ms: None,
    }
}

/// The run's time for evidence: its stdout offset so far, so item times
/// show where they came from.
fn at_ms(at: At, last_offset: u64) -> i64 {
    match at {
        At::Out { offset, .. } => offset as i64,
        _ => last_offset as i64,
    }
}

pub fn decode(mut mapper: impl RunMapper, run: &Run) -> Decoded {
    let mut out = Vec::new();
    let mut last = 0;
    for (at, bytes) in &run.evidence {
        let ms = at_ms(*at, last);
        let events = match *at {
            At::Out { offset, .. } => {
                last = offset;
                mapper.evidence(RunEvidence::Out {
                    offset,
                    line: bytes,
                    at_ms: ms,
                })
            }
            At::In { write } => mapper.evidence(RunEvidence::In {
                req_id: write.into(),
                bytes,
                at_ms: ms,
            }),
            At::End => unreachable!(),
        };
        out.extend(events.into_iter().map(|e| (*at, e)));
    }
    out.extend(
        mapper
            .end(run.ended.clone())
            .into_iter()
            .map(|e| (At::End, e)),
    );
    out
}

/// The reducer's evidence for an event at `at`, `last` being the run's
/// latest stdout offset before it, as [`decode`] times it.
fn evidence(run: RunSeq, at: At, last: u64, end_ms: i64) -> Evidence {
    let (file, offset, len) = match at {
        At::Out { offset, len } => (SpoolFile::Out, offset, len),
        At::In { write } => (SpoolFile::In, write, 0),
        At::End => (SpoolFile::Life, 0, 0),
    };
    Evidence {
        pos: SpoolPos {
            run,
            file,
            offset,
            len,
        },
        at_ms: match at {
            At::End => end_ms,
            _ => at_ms(at, last),
        },
    }
}

/// Folds runs of one session through the reducer: each item in its final
/// form, by seq, and the live state at the end. Panics if an ID gets a
/// second seq.
pub fn reduce(runs: &[(RunSeq, &Decoded)]) -> (Vec<Item>, LiveState) {
    reduce_with(runs, |_| {})
}

/// [`reduce`], calling `each` with the state after every event.
pub fn reduce_with(
    runs: &[(RunSeq, &Decoded)],
    each: impl FnMut(&State),
) -> (Vec<Item>, LiveState) {
    let runs: Vec<_> = runs
        .iter()
        .map(|&(run, decoded)| (run, None, decoded))
        .collect();
    reduce_runs(&runs, each)
}

fn reduce_runs(
    runs: &[(RunSeq, Option<i64>, &Decoded)],
    mut each: impl FnMut(&State),
) -> (Vec<Item>, LiveState) {
    let mut state = State::default();
    let mut items = BTreeMap::new();
    let mut seqs = BTreeMap::new();
    for (run, end_ms, decoded) in runs {
        assert!(
            matches!(
                decoded.first(),
                Some((_, CanonicalEvent::RunStarted { .. }))
            ),
            "a run's first event starts it"
        );
        let end = end_ms.unwrap_or_else(|| {
            decoded
                .iter()
                .filter_map(|(at, _)| match at {
                    At::Out { offset, .. } => Some(*offset as i64),
                    _ => None,
                })
                .max()
                .unwrap_or(0)
        });
        let mut last = 0;
        for (at, event) in decoded.iter().cloned() {
            if let At::Out { offset, .. } = at {
                last = offset;
            }
            for change in state.apply(&evidence(*run, at, last, end), event) {
                match change {
                    ItemChange::Upsert { seq, item } => {
                        let first = *seqs.entry(item.id.clone()).or_insert(seq);
                        assert_eq!(first, seq, "{} has two seqs", item.id);
                        items.insert(seq, item);
                    }
                    // What a client sees streaming must be the item's text.
                    ItemChange::Append {
                        id, base_len, text, ..
                    } => {
                        let item = seqs
                            .get(&id)
                            .and_then(|seq| items.get_mut(seq))
                            .unwrap_or_else(|| panic!("{id} appended before it showed"));
                        let (ItemBody::AssistantText { text: shown, .. }
                        | ItemBody::Reasoning { text: shown }) = &mut item.body
                        else {
                            panic!("{id} appended to {:?}", item.body);
                        };
                        assert_eq!(shown.len(), base_len, "{id}");
                        shown.push_str(&text);
                    }
                }
            }
            each(&state);
        }
    }
    (items.into_values().collect(), state.live().clone())
}

/// `v` with every object's keys in sorted order, so a snapshot reads the
/// same whether serde_json keeps keys sorted or in insertion order (its
/// `preserve_order` feature, which another crate in the build may enable).
fn sorted(v: Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut entries: Vec<_> = map.into_iter().collect();
            entries.sort_by(|(a, _), (b, _)| a.cmp(b));
            Value::Object(entries.into_iter().map(|(k, v)| (k, sorted(v))).collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(sorted).collect()),
        other => other,
    }
}

pub fn snapshot(path: &Path, lines: impl IntoIterator<Item = Value>) {
    let mut actual = String::new();
    for line in lines {
        actual.push_str(&sorted(line).to_string());
        actual.push('\n');
    }
    if std::env::var_os("CHASM_BLESS").is_some() {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, &actual).unwrap();
        return;
    }
    let expected = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{}: {e}; run with CHASM_BLESS=1", path.display()));
    if expected != actual {
        let line = expected
            .lines()
            .zip(actual.lines())
            .position(|(e, a)| e != a)
            .unwrap_or(expected.lines().count().min(actual.lines().count()));
        panic!(
            "{} differs at line {}; run with CHASM_BLESS=1 to accept\nexpected: {}\nactual:   {}",
            path.display(),
            line + 1,
            expected.lines().nth(line).unwrap_or("<end>"),
            actual.lines().nth(line).unwrap_or("<end>"),
        );
    }
}

pub fn at_label(at: At) -> String {
    match at {
        At::Out { offset, .. } => format!("out:{offset}"),
        At::In { write } => format!("in:{write}"),
        At::End => "end".to_owned(),
    }
}

/// Decodes one script with the mapper `make` builds, checks it decodes
/// the same twice, and writes or compares its snapshots at `golden`.
pub fn check<M: RunMapper>(
    name: &str,
    script: &str,
    golden: &Path,
    make: impl Fn(RunSeq) -> M,
) -> (Decoded, Vec<Item>) {
    let run = run_of(script);
    check_run(name, &run, golden, make, |_| {})
}

/// Decodes one [`Run`] with the mapper `make` builds, checks it decodes
/// the same twice, runs `validate` before touching snapshots, and writes
/// or compares its snapshots at `golden`.
pub fn check_run<M: RunMapper>(
    name: &str,
    run: &Run,
    golden: &Path,
    make: impl Fn(RunSeq) -> M,
    validate: impl FnOnce(&Decoded),
) -> (Decoded, Vec<Item>) {
    let decoded = decode(make(RunSeq(1)), run);
    let again = decode(make(RunSeq(1)), run);
    assert_eq!(
        format!("{again:?}"),
        format!("{decoded:?}"),
        "{name}: decodes differ"
    );
    validate(&decoded);
    snapshot(
        &golden.with_extension("events.jsonl"),
        decoded
            .iter()
            .map(|(at, event)| json!({"at": at_label(*at), "event": event})),
    );
    let (items, live) = reduce_runs(&[(RunSeq(1), run.end_ms, &decoded)], |_| {});
    snapshot(
        &golden.with_extension("items.jsonl"),
        items
            .iter()
            .map(|item| serde_json::to_value(item).unwrap())
            .chain([json!({"live": live})]),
    );
    (decoded, items)
}

/// The `.ndjson` recordings in `manifest`'s `fixtures/`, sorted.
pub fn recordings(manifest: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(manifest.join("fixtures"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "ndjson"))
        .collect();
    paths.sort();
    paths
}

/// Checks every recording against its snapshots in `tests/golden/fixtures`
/// and returns each one's name and decoded events.
pub fn check_recordings<M: RunMapper>(
    manifest: &Path,
    make: impl Fn(RunSeq) -> M,
) -> Vec<(String, Decoded)> {
    recordings(manifest)
        .into_iter()
        .map(|path| {
            let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
            let golden = manifest.join("tests/golden/fixtures").join(&name);
            let (decoded, _) = check(&name, &fs::read_to_string(&path).unwrap(), &golden, &make);
            (name, decoded)
        })
        .collect()
}

/// Checks every scenario script against its snapshots in
/// `tests/golden/scenarios`. A script made of a single recording is that
/// recording's snapshot, so only that the recording exists is checked.
pub fn check_scenarios<M: RunMapper>(
    manifest: &Path,
    scenarios: Scenarios,
    make: impl Fn(RunSeq) -> M,
) {
    for (name, scripts) in scenarios {
        for (n, (parts, script)) in scripts
            .iter()
            .zip(scenario::scripts(manifest, scenarios, name).unwrap())
            .enumerate()
        {
            if let [part] = parts
                && part.starts_with("fixtures/")
            {
                assert!(manifest.join(part).exists(), "{name}: {part}");
                continue;
            }
            let golden = manifest
                .join("tests/golden/scenarios")
                .join(format!("{name}-{n}"));
            check(name, &script, &golden, &make);
        }
    }
}
