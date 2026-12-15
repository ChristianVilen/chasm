//! Decodes every recording of the real Pi and every fake-pi scenario into
//! committed snapshots, folds the events through the reducer, and checks
//! what each scenario is there to show.
//!
//! See `chasm_fake::golden` for the snapshots' format and `CHASM_BLESS`.

use std::path::Path;

use chasm_fake::golden::{self, Decoded, Played, Run, at_label, check_recordings, check_scenarios};
use chasm_fake::pi::{self as scenario, SCENARIOS};
use chasm_model::{
    CanonicalEvent, ItemBody, Notice, Request, Resolution, RunSeq, ToolKind, ToolOutcome,
    TurnCause, TurnOutcome,
};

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

fn play(name: &str) -> Played {
    golden::play(&scenario::scripts(name).unwrap(), decode)
}

fn completed() -> TurnOutcome {
    TurnOutcome::Completed {}
}

fn error(message: &str) -> TurnOutcome {
    TurnOutcome::Error {
        message: message.into(),
    }
}

trait PiEvents {
    fn notices(&self) -> Vec<&str>;
    fn causes(&self) -> Vec<&TurnCause>;
}

impl PiEvents for Played {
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
    // An option picked is kept, and so is what the user typed.
    let picked: Vec<&[String]> = (p.resolutions().into_iter())
        .map(|how| match how {
            Resolution::Answered { answers, .. } => answers.as_slice(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        picked,
        [
            &["Blue".to_owned()][..],
            &["Sky".to_owned()],
            &["No".to_owned()]
        ]
    );
    // Two commands the extension handled, each answered with its output,
    // then an agent run whose tool the extension blocked.
    assert_eq!(p.turn_ends(), [completed(), completed(), completed()]);
    let [(ToolKind::Bash, "bash", _, Some(ToolOutcome::Error))] = p.tools()[..] else {
        panic!("{:?}", p.tools());
    };
    assert_eq!(p.texts(), ["picked Blue Sky", "pong", "REFUSED"]);

    let p = play("resume");
    assert_eq!(p.texts(), ["First.", "Teal."]);
    assert_eq!(p.turn_ends(), [completed(), completed()]);

    let p = play("crash-mid-turn");
    assert_eq!(p.texts(), ["1, 2,", "Teal."]);
    assert!(matches!(p.live.run, chasm_model::RunState::Ended { .. }));

    let p = play("model-error");
    assert_eq!(p.notices(), ["429 rate limited: try again in 20s"]);
    assert_eq!(
        p.items
            .iter()
            .filter(|i| matches!(
                i.body,
                ItemBody::Notice {
                    notice: Notice::ProviderRetry { .. }
                }
            ))
            .count(),
        1
    );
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
    assert_eq!(p.resolutions(), [&Resolution::Refused {}]);
    assert_eq!(p.turn_ends(), [completed()]);
}
