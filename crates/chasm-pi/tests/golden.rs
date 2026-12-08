//! Decodes every recording of the real Pi and every fake-pi scenario into
//! committed snapshots, folds the events through the reducer, and checks
//! what each scenario is there to show.
//!
//! See `chasm_fake::golden` for the snapshots' format and `CHASM_BLESS`.

use std::path::Path;

use chasm_fake::golden::{
    self, Decoded, Run, at_label, check_recordings, check_scenarios, reduce, run_of,
};
use chasm_model::{
    CanonicalEvent, Item, ItemBody, LiveState, Notice, Request, Resolution, RunSeq, ToolKind,
    ToolOutcome, TurnCause, TurnOutcome,
};
use chasm_pi::scenario::{self, SCENARIOS};
use serde_json::Value;

fn manifest() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn decode(seq: RunSeq, run: &Run) -> Decoded {
    golden::decode(chasm_pi::mapper(seq), run)
}

#[test]
fn real_pi_recordings() {
    let recordings = check_recordings(manifest(), chasm_pi::mapper);
    assert_eq!(recordings.len(), 4, "four recorded sessions");
    // Every recorded line is a known one.
    for (name, decoded) in recordings {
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
fn fake_pi_scenarios() {
    check_scenarios(manifest(), SCENARIOS, chasm_pi::mapper);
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
                ItemBody::AssistantText { text, .. } => Some(text.as_str()),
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

impl Played {
    fn notices(&self) -> Vec<&str> {
        self.items
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::Notice {
                    notice: Notice::Error { message },
                } => Some(message.as_str()),
                _ => None,
            })
            .collect()
    }

    fn causes(&self) -> Vec<&TurnCause> {
        self.events
            .iter()
            .filter_map(|e| match e {
                CanonicalEvent::TurnStarted { cause, .. } => Some(cause),
                _ => None,
            })
            .collect()
    }
}

/// The point of each scenario, on top of its snapshot.
#[test]
fn each_scenario_shows_what_it_is_for() {
    let p = play("simple-turn");
    assert_eq!(p.texts(), ["Hello!"]);
    assert_eq!(p.turn_ends(), [completed()]);
    assert_eq!(p.live.model.as_deref(), Some("openai-codex/gpt-6.2-astra"));
    assert_eq!(p.live.effort.as_deref(), Some("medium"));
    assert_eq!(p.live.context.as_ref().and_then(|c| c.window), Some(272000));
    let names: Vec<_> = p.live.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(
        names,
        ["openai-codex/gpt-6.2-astra", "deepseek/deepseek-flash"]
    );
    assert_eq!(p.live.models[1].efforts, ["off", "low", "high", "max"]);
    assert_eq!(p.live.commands[0].name, "review");
    assert_eq!(p.sessions(), ["01a24d60-0000-7000-8000-000000000001"]);

    // A model and thinking level chosen between turns: the change shows
    // in the timeline, and the next turn runs on them.
    let p = play("choose");
    assert_eq!(p.texts(), ["Hello!", "Hello!"]);
    assert_eq!(p.live.model.as_deref(), Some("deepseek/deepseek-flash"));
    assert_eq!(p.live.effort.as_deref(), Some("low"));
    assert_eq!(
        p.live.context.as_ref().and_then(|c| c.window),
        Some(1000000)
    );
    assert_eq!(p.turn_ends(), [completed(), completed()]);
    assert!(
        p.items.iter().any(|i| matches!(
            &i.body,
            ItemBody::Notice {
                notice: Notice::ModelChanged { .. }
            }
        )),
        "{:?}",
        p.items
    );

    let p = play("tool-run");
    let [(ToolKind::Bash, "bash", input, Some(ToolOutcome::Success))] = p.tools()[..] else {
        panic!("{:?}", p.tools());
    };
    assert_eq!(input["command"], "cat a.txt");
    assert_eq!(p.turn_ends(), [completed()]);
    assert_eq!(p.texts().len(), 1);
    assert!(p.live.usage.as_ref().is_some_and(|u| u.output_tokens > 0));

    let p = play("abort");
    assert_eq!(p.turn_ends(), [TurnOutcome::Interrupted {}]);
    let text = p
        .items
        .iter()
        .find(|i| matches!(i.body, ItemBody::AssistantText { .. }))
        .unwrap();
    assert_eq!(text.status, chasm_model::ItemStatus::Interrupted);
    assert!(p.texts()[0].starts_with("1\n2\n"));

    let p = play("steer-model");
    assert!(matches!(
        p.causes()[..],
        [TurnCause::Prompt { .. }, TurnCause::Steer { .. }]
    ));
    assert_eq!(p.turn_ends(), [completed(), completed()]);
    assert_eq!(p.live.model.as_deref(), Some("deepseek/deepseek-flash"));
    assert_eq!(p.live.effort.as_deref(), Some("low"));
    assert_eq!(
        p.notices(),
        ["Pi can't switch to nope/none: Model not found: nope/none"]
    );
    assert!(p.texts().last().unwrap().contains("MEOW"));
    assert!(
        p.items
            .iter()
            .any(|i| matches!(&i.body, ItemBody::Reasoning { text } if !text.is_empty()))
    );

    let p = play("dialogs");
    let [
        Request::Question { questions: select },
        Request::Question { questions: input },
        Request::Question { questions: confirm },
    ] = &p.requests()[..]
    else {
        panic!("{:?}", p.requests());
    };
    assert_eq!(select[0].question, "Pick a colour");
    assert_eq!(select[0].options.len(), 2);
    assert!(input[0].options.is_empty());
    assert_eq!(confirm[0].options[0].label, "Yes");
    assert!(confirm[0].question.contains("echo chasm-guarded"));
    assert_eq!(p.resolutions().len(), 3);
    // Two commands the extension handled, then an agent run whose tool
    // the extension blocked.
    assert_eq!(p.turn_ends(), [completed(), completed(), completed()]);
    let [(ToolKind::Bash, "bash", _, Some(ToolOutcome::Error))] = p.tools()[..] else {
        panic!("{:?}", p.tools());
    };
    assert_eq!(p.texts(), ["REFUSED"]);

    let p = play("resume");
    assert_eq!(p.texts(), ["First.", "Teal."]);
    assert_eq!(p.turn_ends(), [completed(), completed()]);

    let p = play("crash-mid-turn");
    assert_eq!(p.texts(), ["1, 2,", "Teal."]);
    assert!(matches!(p.live.run, chasm_model::RunState::Ended { .. }));

    let p = play("model-error");
    assert_eq!(p.turn_ends(), [error("429 rate limited: try again in 20s")]);
    assert_eq!(
        p.live.last_turn_error.as_deref(),
        Some("429 rate limited: try again in 20s")
    );

    let p = play("prompt-refused");
    assert_eq!(
        p.turn_ends(),
        [
            error("Cannot submit a prompt while compaction is in progress"),
            completed()
        ]
    );

    let p = play("unknown-event");
    let raws = p
        .events
        .iter()
        .filter(|e| matches!(e, CanonicalEvent::Raw { .. }))
        .count();
    assert_eq!(raws, 2, "the unknown event and the line that isn't JSON");
    assert_eq!(p.notices(), ["Extension failed to load config"]);
    let [Request::Unsupported { subtype, .. }] = &p.requests()[..] else {
        panic!("{:?}", p.requests());
    };
    assert_eq!(subtype, "pick_file");
    assert_eq!(
        p.resolutions(),
        [&Resolution::Denied {
            action: None,
            message: None
        }]
    );
    assert_eq!(p.turn_ends(), [completed()]);
}
