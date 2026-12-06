//! Decodes every recording of the real agy and every fake-agy scenario
//! into committed snapshots, folds the events through the reducer, and
//! checks what each scenario is there to show.
//!
//! A script's `in` lines are chasm's writes and its `out` lines agy's
//! stdout, in order, as the shim would have observed them. Each input has
//! two snapshots under `tests/golden/`: `.events.jsonl`, one event per line
//! with the evidence it came from (`out:<offset>`, `in:<write>` or `end`),
//! and `.items.jsonl`, the transcript the reducer builds from them, then
//! the live state. Run with `CHASM_BLESS=1` to rewrite them.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use chasm_agy::scenario::{self, SCENARIOS, Step};
use chasm_model::reducer::{Evidence, ItemChange, State};
use chasm_model::{
    AlwaysOffer, CanonicalEvent, Item, ItemBody, LiveState, Request, Resolution, RunEvidence,
    RunMapper, RunOutcome, RunSeq, SpoolFile, SpoolPos, ToolKind, ToolOutcome, TurnCause,
    TurnOutcome,
};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug)]
enum At {
    Out { offset: u64, len: u64 },
    In { write: u64 },
    End,
}

type Decoded = Vec<(At, CanonicalEvent)>;

/// One run's evidence and how it ended.
struct Run {
    evidence: Vec<(At, Vec<u8>)>,
    ended: RunOutcome,
}

fn manifest() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// A script as the evidence of one run: each message as one line, as it
/// was written or printed.
fn run_of(script: &str) -> Run {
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
            Step::Sleep(_) => {}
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
    Run { evidence, ended }
}

/// The run's time for evidence: its stdout offset so far, so item times
/// show where they came from.
fn at_ms(at: At, last_offset: u64) -> i64 {
    match at {
        At::Out { offset, .. } => offset as i64,
        _ => last_offset as i64,
    }
}

fn decode(seq: RunSeq, run: &Run) -> Decoded {
    let mut mapper = chasm_agy::mapper(seq);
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
fn reduce(runs: &[(RunSeq, &Decoded)]) -> (Vec<Item>, LiveState) {
    let mut state = State::default();
    let mut items = BTreeMap::new();
    let mut seqs = BTreeMap::new();
    for (run, decoded) in runs {
        assert!(
            matches!(
                decoded.first(),
                Some((_, CanonicalEvent::RunStarted { .. }))
            ),
            "a run's first event starts it"
        );
        let end = decoded
            .iter()
            .filter_map(|(at, _)| match at {
                At::Out { offset, .. } => Some(*offset as i64),
                _ => None,
            })
            .max()
            .unwrap_or(0);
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
                        let item = items
                            .get_mut(&seqs[&id])
                            .unwrap_or_else(|| panic!("{id} appended before it showed"));
                        let (ItemBody::AssistantText { text: shown }
                        | ItemBody::Reasoning { text: shown }) = &mut item.body
                        else {
                            panic!("{id} appended to {:?}", item.body);
                        };
                        assert_eq!(shown.len(), base_len, "{id}");
                        shown.push_str(&text);
                    }
                }
            }
        }
    }
    (items.into_values().collect(), state.live().clone())
}

fn snapshot(path: &Path, lines: impl IntoIterator<Item = Value>) {
    let mut actual = String::new();
    for line in lines {
        actual.push_str(&line.to_string());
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

fn at_label(at: At) -> String {
    match at {
        At::Out { offset, .. } => format!("out:{offset}"),
        At::In { write } => format!("in:{write}"),
        At::End => "end".to_owned(),
    }
}

/// Decodes one script, checks it decodes the same twice, and writes or
/// compares its snapshots at `golden`.
fn check(name: &str, script: &str, golden: &Path) -> (Decoded, Vec<Item>) {
    let run = run_of(script);
    let decoded = decode(RunSeq(1), &run);
    let again = decode(RunSeq(1), &run);
    assert_eq!(
        format!("{again:?}"),
        format!("{decoded:?}"),
        "{name}: decodes differ"
    );
    snapshot(
        &golden.with_extension("events.jsonl"),
        decoded
            .iter()
            .map(|(at, event)| json!({"at": at_label(*at), "event": event})),
    );
    let (items, live) = reduce(&[(RunSeq(1), &decoded)]);
    snapshot(
        &golden.with_extension("items.jsonl"),
        items
            .iter()
            .map(|item| serde_json::to_value(item).unwrap())
            .chain([json!({"live": live})]),
    );
    (decoded, items)
}

fn fixtures() -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(manifest().join("fixtures"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "ndjson"))
        .collect();
    paths.sort();
    paths
}

#[test]
fn real_agy_recordings() {
    let paths = fixtures();
    assert_eq!(paths.len(), 20, "A0 recorded 20 sessions");
    for path in paths {
        let name = path.file_stem().unwrap().to_str().unwrap().to_owned();
        let golden = manifest().join("tests/golden/fixtures").join(&name);
        let (decoded, _) = check(&name, &fs::read_to_string(&path).unwrap(), &golden);
        // agy 1.5.25's whole output is known.
        for (at, event) in &decoded {
            assert!(
                !matches!(event, CanonicalEvent::Raw { .. }),
                "{name}: kept raw at {}: {event:?}",
                at_label(*at)
            );
        }
    }
}

/// Each scenario script made of a single recording is that recording's
/// snapshot; the others have their own.
#[test]
fn fake_agy_scenarios() {
    for (name, scripts) in SCENARIOS {
        for (n, (parts, script)) in scripts
            .iter()
            .zip(scenario::scripts(name).unwrap())
            .enumerate()
        {
            if let [part] = parts
                && part.starts_with("fixtures/")
            {
                assert!(manifest().join(part).exists(), "{name}: {part}");
                continue;
            }
            let golden = manifest()
                .join("tests/golden/scenarios")
                .join(format!("{name}-{n}"));
            check(name, &script, &golden);
        }
    }
}

/// What one scenario decodes to, folded with the runs before it.
struct Played {
    events: Vec<CanonicalEvent>,
    items: Vec<Item>,
    live: LiveState,
}

fn play(name: &str) -> Played {
    let decoded: Vec<Decoded> = scenario::scripts(name)
        .unwrap()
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
    fn turn_ends(&self) -> Vec<TurnOutcome> {
        self.events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::TurnEnded { outcome, .. } => Some(outcome.clone()),
                _ => None,
            })
            .collect()
    }

    fn requests(&self) -> Vec<&Request> {
        self.events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::RequestOpened { req, .. } => Some(req),
                _ => None,
            })
            .collect()
    }

    fn resolutions(&self) -> Vec<&Resolution> {
        self.events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::RequestResolved { how, .. } => Some(how),
                _ => None,
            })
            .collect()
    }

    fn tools(&self) -> Vec<(ToolKind, &str, &Value, Option<ToolOutcome>)> {
        self.items
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::ToolCall {
                    tool,
                    name,
                    input,
                    result,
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

    fn texts(&self) -> Vec<&str> {
        self.items
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::AssistantText { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn sessions(&self) -> Vec<&str> {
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

fn completed() -> TurnOutcome {
    TurnOutcome::Completed {}
}

fn error(message: &str) -> TurnOutcome {
    TurnOutcome::Error {
        message: message.into(),
    }
}

/// The point of each §7 scenario, on top of its snapshot.
#[test]
fn each_scenario_shows_what_it_is_for() {
    let p = play("simple-turn");
    assert_eq!(p.texts(), ["2+2 = 4"]);
    assert!(
        p.items.iter().any(
            |i| matches!(&i.body, ItemBody::Reasoning { text } if text == "Adding two numbers.")
        )
    );
    assert_eq!(p.live.todos.len(), 2);
    // By the name agy lists for the model's ID.
    assert_eq!(p.live.model.as_deref(), Some("Gemini 4 Neon (High)"));
    assert_eq!(p.turn_ends(), [completed()]);

    let p = play("tool-run");
    let [(ToolKind::Bash, "run_command", input, Some(ToolOutcome::Success))] = p.tools()[..] else {
        panic!("{:?}", p.tools());
    };
    assert!(input["command"].is_string());
    assert!(p.requests().is_empty());

    let p = play("approval-allow");
    assert!(matches!(
        p.requests()[..],
        [Request::Approval { always: None, .. }]
    ));
    assert_eq!(p.resolutions(), [&Resolution::Approved { action: None }]);

    let p = play("approval-deny");
    assert!(matches!(p.resolutions()[..], [Resolution::Denied { .. }]));
    assert!(matches!(
        p.tools()[..],
        [(_, _, _, Some(ToolOutcome::Error))]
    ));
    // agy ends the turn with no reply.
    assert_eq!(p.texts(), Vec::<&str>::new());
    assert_eq!(p.turn_ends(), [completed()]);

    let p = play("approval-always");
    let [
        Request::Approval {
            always:
                Some(AlwaysOffer::Option {
                    option_id,
                    warning: Some(_),
                    ..
                }),
            input,
            ..
        },
    ] = &p.requests()[..]
    else {
        panic!("{:?}", p.requests());
    };
    assert_eq!(option_id, "allow_always");
    assert_eq!(input["command"], "git status");
    assert_eq!(p.resolutions(), [&Resolution::Approved { action: None }]);

    let p = play("question");
    let [Request::Question { questions }] = &p.requests()[..] else {
        panic!("{:?}", p.requests());
    };
    assert_eq!(questions.len(), 2);
    assert!(questions[1].multi_select);
    assert_eq!(p.resolutions(), [&Resolution::Answered { action: None }]);

    let p = play("cancel-mid-tool");
    assert!(
        p.tools()
            .iter()
            .any(|t| t.3 == Some(ToolOutcome::Interrupted))
    );
    assert_eq!(p.turn_ends()[0], TurnOutcome::Interrupted {});
    assert_eq!(p.turn_ends()[1..], [completed()]);

    let p = play("steer");
    let causes: Vec<_> = p
        .events
        .iter()
        .filter_map(|e| match e {
            CanonicalEvent::TurnStarted { cause, .. } => Some(cause),
            _ => None,
        })
        .collect();
    assert!(matches!(
        causes[..],
        [TurnCause::Prompt { .. }, TurnCause::Steer { .. }]
    ));
    assert_eq!(p.turn_ends(), [completed(), completed()]);
    let users = p
        .items
        .iter()
        .filter(|i| matches!(i.body, ItemBody::UserMessage { .. }));
    assert_eq!(users.count(), 2);
    assert!(p.texts().concat().contains("STEERED"));

    let p = play("resume");
    let sessions = p.sessions();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0], sessions[1]);
    assert_eq!(p.turn_ends(), [completed(), completed()]);
    assert!(p.texts().concat().contains("PELICAN"));

    let p = play("resume-not-found");
    let ends = p.turn_ends();
    assert!(
        matches!(&ends[0], TurnOutcome::Error { message } if message.starts_with("agy can't resume this session: Failed to read session"))
    );
    assert!(
        matches!(&ends[1], TurnOutcome::Error { message } if message.starts_with("Session not found"))
    );
    assert!(p.sessions().is_empty());

    let p = play("crash-mid-turn");
    // The crash leaves the command without a result; the resumed run
    // carries on in the same session.
    assert!(
        p.tools()
            .iter()
            .any(|t| t.3 == Some(ToolOutcome::Interrupted))
    );
    let ends: Vec<_> = p
        .events
        .iter()
        .filter_map(|e| match e {
            CanonicalEvent::RunEnded { outcome } => Some(outcome),
            _ => None,
        })
        .collect();
    assert!(matches!(
        ends[0],
        RunOutcome::Exited {
            signal: Some(9),
            ..
        }
    ));
    let sessions = p.sessions();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0], sessions[1]);

    let p = play("unknown-update");
    let raws = p
        .events
        .iter()
        .filter(|e| matches!(e, CanonicalEvent::Raw { .. }));
    assert_eq!(raws.count(), 3);
    assert_eq!(p.live.model.as_deref(), Some("gemini-4-neon-medium"));

    let p = play("unsupported-request");
    assert!(
        matches!(&p.requests()[..], [Request::Unsupported { subtype, .. }] if subtype == "fs/read_text_file")
    );
    assert!(matches!(
        p.resolutions()[..],
        [Resolution::Denied {
            message: Some(_),
            ..
        }]
    ));
    assert_eq!(p.turn_ends(), [completed()]);

    let p = play("signed-out");
    assert_eq!(
        p.turn_ends(),
        [error("agy is signed out — run `agy` once to log in")]
    );
    assert_eq!(
        p.live.last_turn_error.as_deref(),
        Some("agy is signed out — run `agy` once to log in")
    );

    let p = play("old-version");
    assert_eq!(
        p.turn_ends(),
        [error("agy 1.4.0 is too old; chasm needs 1.5.5 or later")]
    );
}

/// The recorded runs of one session fold into one transcript, each prompt
/// in its own run.
#[test]
fn resumed_runs_share_a_session() {
    for pair in [
        ["resume-1", "resume-2"],
        ["crash-resume-1", "crash-resume-2"],
    ] {
        let decoded: Vec<_> = pair
            .iter()
            .enumerate()
            .map(|(n, name)| {
                let script =
                    fs::read_to_string(manifest().join(format!("fixtures/{name}.ndjson"))).unwrap();
                decode(RunSeq(n as u32 + 1), &run_of(&script))
            })
            .collect();
        let (items, _) = reduce(&[(RunSeq(1), &decoded[0]), (RunSeq(2), &decoded[1])]);
        let prompts: Vec<_> = items
            .iter()
            .filter(|item| item.id.as_str().starts_with("user:"))
            .map(|item| item.turn.map(|turn| turn.run))
            .collect();
        assert_eq!(prompts, [Some(RunSeq(1)), Some(RunSeq(2))], "{pair:?}");
    }
}

/// A script of `out` lines after the simple turn's handshake and prompt,
/// with the prompt answered `end_turn` at the end.
fn after_prompt(updates: &[Value]) -> Played {
    let head = scenario::scripts("simple-turn").unwrap().remove(0);
    let head: Vec<&str> = head.lines().take(5).collect();
    let mut script = head.join("\n") + "\n";
    let session = "5c1f0e2a-7b44-4d0e-9a51-3f2d8c6b1e07";
    for update in updates {
        let line = json!({"dir": "out", "msg": {"jsonrpc": "2.0", "method": "session/update",
            "params": {"sessionId": session, "update": update}}});
        script.push_str(&format!("{line}\n"));
    }
    script.push_str(r#"{"dir": "out", "msg": {"jsonrpc": "2.0", "id": 3, "result": {"stopReason": "end_turn"}}}"#);
    let decoded = decode(RunSeq(1), &run_of(&script));
    let (items, live) = reduce(&[(RunSeq(1), &decoded)]);
    Played {
        events: decoded.into_iter().map(|(_, e)| e).collect(),
        items,
        live,
    }
}

#[test]
fn agys_failure_text_ends_the_turn_with_an_error_unless_work_went_on() {
    let chunk = |text: &str| json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}});
    let failed = "⚠ Model produced invalid output.";
    let p = after_prompt(&[chunk(failed)]);
    assert_eq!(p.turn_ends(), [error(failed)]);
    assert_eq!(p.live.last_turn_error.as_deref(), Some(failed));
    // The text stays in the transcript.
    assert_eq!(p.texts(), [failed]);

    let retried = json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "name": "list_dir",
        "kind": "read", "status": "in_progress", "rawInput": {"DirectoryPath": "/w"}});
    let p = after_prompt(&[chunk(failed), retried, chunk("Done.")]);
    assert_eq!(p.turn_ends(), [completed()]);
}

#[test]
fn a_subagent_call_is_a_subagent_item() {
    let call = json!({"sessionUpdate": "tool_call", "toolCallId": "c1", "name": "invoke_subagent",
        "kind": "other", "title": "Research the bug", "status": "in_progress",
        "rawInput": {"Prompt": "find the race"}});
    let p = after_prompt(&[call]);
    let subagents: Vec<_> = p
        .items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::Subagent {
                description,
                prompt,
                ..
            } => Some((description.as_str(), prompt.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(subagents, [("Research the bug", "find the race")]);
}
