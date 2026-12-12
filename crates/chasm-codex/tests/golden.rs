//! Decodes every recording of the real Codex and every fake-codex scenario into
//! committed snapshots, folds the events through the reducer, and checks
//! what each scenario is there to show.
//!
//! See `chasm_fake::golden` for the snapshots' format and `CHASM_BLESS`.

use std::path::Path;

use chasm_fake::codex::{self as scenario, SCENARIOS};
use chasm_fake::golden::{
    self, Decoded, Run, at_label, check_recordings, check_scenarios, reduce, run_of,
};
use chasm_model::{
    CanonicalEvent, Item, ItemBody, LiveState, Notice, Request, Resolution, RunSeq, ToolKind,
    ToolOutcome, TurnCause, TurnOutcome,
};
use serde_json::Value;

fn manifest() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn decode(seq: RunSeq, run: &Run) -> Decoded {
    golden::decode(chasm_codex::mapper(seq), run)
}

fn replay_notifications(messages: &[Value]) -> Vec<Item> {
    let script = messages
        .iter()
        .map(|msg| serde_json::json!({"dir":"out", "msg":msg}).to_string())
        .collect::<Vec<_>>()
        .join("\n");
    let run = RunSeq(1);
    reduce(&[(run, &decode(run, &run_of(&script)))]).0
}

#[test]
fn a_patch_replays_each_file_and_only_the_latest_turn_diff() {
    use serde_json::json;
    let a = "@@ -1 +1,2 @@\n-old\n+one\n+two\n";
    let b = "@@ -1 +1,2 @@\n head\n+draft\n";
    let change = |path, diff| json!({"path":path, "kind":{"type":"update"}, "diff":diff});
    let patch = |id, changes| {
        json!({"method":"item/completed", "params":{
        "item":{"id":id, "type":"fileChange", "status":"completed", "changes":changes}}})
    };
    let diff = |turn, text: &str| {
        json!({"method":"turn/diff/updated",
        "params":{"turnId":turn, "diff":text}})
    };
    let both = format!(
        "diff --git a//other/a b//other/a\n--- a//other/a\n+++ b//other/a\n{a}\
        diff --git a//other/b b//other/b\n--- a//other/b\n+++ b//other/b\n{b}"
    );
    let mut messages = vec![
        json!({"method":"turn/started","params":{"turn":{"id":"t"}}}),
        json!({"method":"item/started","params":{"item":{
            "id":"p","type":"fileChange","status":"inProgress","changes":[]}}}),
        patch("p", vec![change("/other/a", a), change("/other/b", b)]),
        diff("t", &both),
        patch(
            "q",
            vec![change("/other/b", "@@ -2 +2 @@\n-draft\n+final\n")],
        ),
        diff("t", &both.replace("draft", "final")),
        diff("unrelated", ""),
        json!({"method":"turn/completed","params":{"turn":{"id":"t","status":"completed"}}}),
    ];
    let items = replay_notifications(&messages);
    assert_eq!(items, replay_notifications(&messages));
    let calls: Vec<_> = items
        .iter()
        .filter_map(|i| match &i.body {
            ItemBody::ToolCall {
                tool: ToolKind::Edit,
                input,
                result: Some(r),
                ..
            } => {
                assert_eq!(r.outcome, ToolOutcome::Success);
                Some((
                    input["file_path"].as_str().unwrap(),
                    r.patch[0].lines.last().unwrap().as_str(),
                ))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        calls,
        [
            ("/other/a", "+two"),
            ("/other/b", "+draft"),
            ("/other/b", "+final")
        ]
    );
    let mut diffs = items.iter().filter_map(|i| match &i.body {
        ItemBody::TurnDiff { files } => Some(files),
        _ => None,
    });
    let files = diffs.next().unwrap();
    assert!(diffs.next().is_none());
    assert_eq!(files.len(), 2);
    assert!(files["/other/b"].ends_with(" head\n+final\n"));

    // Without the final update the earlier snapshot would hide the correction.
    messages.remove(5);
    assert!(
        !replay_notifications(&messages)
            .iter()
            .any(|i| matches!(i.body, ItemBody::TurnDiff { .. }))
    );
}

#[test]
fn a_patch_without_a_turn_diff_keeps_each_result() {
    for (status, outcome) in [
        ("completed", ToolOutcome::Success),
        ("declined", ToolOutcome::Error),
        ("failed", ToolOutcome::Error),
    ] {
        let items =
            replay_notifications(&[serde_json::json!({"method":"item/completed", "params":{
            "item":{"id":"p","type":"fileChange","status":status,"changes":[
                {"path":"a","kind":{"type":"add"},"diff":"new\n"},
                {"path":"b","kind":{"type":"delete"},"diff":"old\n"}
            ]}}})]);
        let calls: Vec<_> = items
            .iter()
            .filter_map(|i| match &i.body {
                ItemBody::ToolCall {
                    tool,
                    input,
                    result: Some(r),
                    ..
                } => {
                    assert_eq!(r.outcome, outcome);
                    Some((*tool, input, r))
                }
                _ => None,
            })
            .collect();
        let [(ToolKind::Write, added, _), (ToolKind::Edit, _, deleted)] = calls[..] else {
            panic!("{items:?}")
        };
        assert_eq!(added["content"], "new\n");
        assert_eq!(deleted.patch[0].lines, ["-old"]);
    }
}

#[test]
fn real_codex_recordings() {
    let recordings = check_recordings(manifest(), chasm_codex::mapper);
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
fn fake_codex_scenarios() {
    check_scenarios(manifest(), SCENARIOS, chasm_codex::mapper);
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

/// The point of each scenario, on top of its snapshot.
#[test]
fn each_scenario_shows_what_it_is_for() {
    // A command the read-only sandbox blocked, approved: its card names
    // the command and the tool call it gates. Codex offered no approval
    // for the thread, only one changing its exec policy, which chasm
    // doesn't take.
    let p = play("tool-approval");
    let [
        Request::Approval {
            tool,
            input,
            item: Some(item),
            always: None,
            ..
        },
    ] = &p.requests()[..]
    else {
        panic!("{:?}", p.requests());
    };
    assert_eq!(
        (tool.as_str(), input["command"].as_str()),
        ("Bash", Some("touch b.txt"))
    );
    assert!(item.as_str().starts_with("tool:"), "{item}");
    assert_eq!(
        p.resolutions(),
        [&Resolution::Approved {
            action: None,
            always: false,
            rules: Vec::new(),
        }]
    );
    let [(ToolKind::Bash, "Bash", input, Some(ToolOutcome::Success))] = p.tools()[..] else {
        panic!("{:?}", p.tools());
    };
    assert_eq!(input["command"], "touch b.txt");
    assert_eq!(p.texts().last(), Some(&"done"));
    assert_eq!(p.turn_ends(), [completed()]);
    assert_eq!(p.live.model.as_deref(), Some("gpt-6-astra"));
    assert_eq!(p.live.effort.as_deref(), Some("xhigh"));
    assert_eq!(p.live.context.as_ref().and_then(|c| c.window), Some(258400));
    assert!(p.live.usage.as_ref().is_some_and(|u| u.output_tokens > 0));
    let names: Vec<_> = p.live.models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(names, ["gpt-6.2-sol", "gpt-6.2-astra", "gpt-6-astra"]);
    assert!(p.live.models[0].efforts.contains(&"low".to_owned()));
    assert_eq!(p.sessions(), ["01a24def-bd19-7ba1-b239-cfdfe316bbf7"]);

    // A file Codex's patch adds, approved; a turn on another model; a
    // turn interrupted mid-stream.
    let p = play("session");
    let [
        Request::Approval {
            tool,
            input,
            always: Some(always),
            ..
        },
    ] = &p.requests()[..]
    else {
        panic!("{:?}", p.requests());
    };
    assert_eq!(
        (tool.as_str(), input["file_path"].as_str()),
        ("Write", Some("/w/c.txt"))
    );
    assert!(
        matches!(always, chasm_model::AlwaysOffer::Option { option_id, .. } if option_id == "acceptForSession")
    );
    let [(ToolKind::Write, "Write", input, Some(ToolOutcome::Success))] = p.tools()[..] else {
        panic!("{:?}", p.tools());
    };
    assert_eq!(input["content"], "hi\n");
    assert_eq!(
        p.turn_ends(),
        [completed(), completed(), TurnOutcome::Interrupted {}]
    );
    assert_eq!(p.live.model.as_deref(), Some("gpt-6.2-sol"));
    assert_eq!(p.live.effort.as_deref(), Some("low"));

    // A model and an effort chosen between turns: the change shows in the
    // timeline, and the interrupt that ends the next turn leaves its text
    // interrupted.
    let p = play("choose");
    assert_eq!(p.live.model.as_deref(), Some("gpt-6.2-sol"));
    assert_eq!(p.live.effort.as_deref(), Some("low"));
    assert_eq!(p.turn_ends(), [completed(), TurnOutcome::Interrupted {}]);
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
    let last = p
        .items
        .iter()
        .rev()
        .find(|i| matches!(i.body, ItemBody::AssistantText { .. }))
        .unwrap();
    assert_eq!(last.status, chasm_model::ItemStatus::Interrupted);

    // A new process resumes the thread and Codex remembers it.
    let p = play("resume");
    let sessions = p.sessions();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0], sessions[1]);
    assert_eq!(p.turn_ends(), [completed(), completed()]);

    // A request chasm doesn't serve is kept unsupported, and Codex's
    // notifications chasm doesn't know stay raw.
    let p = play("unsupported");
    let [Request::Unsupported { subtype, .. }] = &p.requests()[..] else {
        panic!("{:?}", p.requests());
    };
    assert_eq!(subtype, "mcpServer/elicitation/request");
    assert_eq!(p.resolutions(), [&Resolution::Refused {}]);
    let raws = p
        .events
        .iter()
        .filter(|e| matches!(e, CanonicalEvent::Raw { .. }))
        .count();
    assert_eq!(raws, 1);
    assert_eq!(p.texts(), ["Teal."]);
    assert_eq!(p.turn_ends(), [completed()]);

    // Codex's question for the user is a question card, answered by its
    // ID.
    let p = play("question");
    let [Request::Question { questions }] = &p.requests()[..] else {
        panic!("{:?}", p.requests());
    };
    assert_eq!(questions[0].id.as_deref(), Some("colour"));
    assert_eq!(questions[0].options[0].label, "Teal");
    assert_eq!(p.resolutions(), [&Resolution::Answered { action: None }]);
    assert_eq!(p.texts(), ["Teal."]);

    // A prompt steering the running turn continues it as its own turn
    // of chasm's, under Codex's same turn; both end with it.
    let p = play("steer");
    let named: Vec<_> = p
        .events
        .iter()
        .filter_map(|e| match e {
            CanonicalEvent::TurnNamed { turn, native } => Some((turn.n, native.as_str())),
            _ => None,
        })
        .collect();
    let codex_turn = "01a24e00-0000-7000-8000-000000000001";
    assert_eq!(named, [(1, codex_turn), (2, codex_turn)]);
    let causes: Vec<_> = p
        .events
        .iter()
        .filter_map(|e| match e {
            CanonicalEvent::TurnStarted { cause, .. } => Some(cause.clone()),
            _ => None,
        })
        .collect();
    assert!(matches!(
        causes[..],
        [TurnCause::Prompt { .. }, TurnCause::Steer { .. }]
    ));
    assert_eq!(p.turn_ends(), [completed(), completed()]);
    assert_eq!(p.texts(), ["Teal it is."]);

    // A run forking a thread goes on in the new one. Only the turn's last
    // reply can be forked from, through Codex's turn; the plan's weekly
    // limit is its usage, and a model's own limit is left out.
    let p = play("fork");
    assert_eq!(p.sessions(), ["01a24f00-0000-7000-8000-0000000000c1"]);
    let replies: Vec<_> = (p.items.iter())
        .filter_map(|i| match &i.body {
            ItemBody::AssistantText { text, resume_at } => {
                Some((text.as_str(), resume_at.as_deref(), i.status))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        replies,
        [
            (
                "Checking the theme.",
                None,
                chasm_model::ItemStatus::Complete
            ),
            (
                "Teal too.",
                Some("01a24f00-0000-7000-8000-000000000002"),
                chasm_model::ItemStatus::Complete
            ),
        ]
    );
    let usage = p.live.plan_usage.as_ref().unwrap();
    assert_eq!(
        usage.windows,
        [chasm_model::PlanWindow {
            span: chasm_model::PlanSpan::SevenDays,
            used_pct: 61,
            resets_at_ms: Some(1_796_887_910_000),
            group: None,
        }]
    );
    assert_eq!(p.live.rate_limit_rejection, None);
}

/// Codex's subagents are one card each, whichever of its tools started
/// them, with their own work under them and their report, failure or
/// closing as their result. Waiting and closing are calls naming them.
#[test]
fn subagents_are_cards_with_their_work_under_them() {
    let p = play("subagents");
    let cards: Vec<(&str, &str, Option<&str>, ToolOutcome, bool)> = (p.items.iter())
        .filter_map(|i| match &i.body {
            ItemBody::Subagent {
                description,
                prompt,
                agent,
                result: Some(result),
                ended_ms: Some(_),
                ..
            } => Some((
                description.as_str(),
                prompt.as_str(),
                agent.model.as_deref(),
                result.outcome,
                agent.closed,
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        cards,
        [
            (
                "explore",
                "",
                Some("gpt-6.2-astra"),
                ToolOutcome::Success,
                false
            ),
            (
                "tests",
                "Run the parser's test suite and report each failure with its cause.",
                Some("gpt-6.2-sol"),
                ToolOutcome::Error,
                false
            ),
            (
                "docs",
                "",
                Some("gpt-6.2-sol"),
                ToolOutcome::Interrupted,
                true
            ),
        ]
    );
    let report = p.items.iter().find_map(|i| match &i.body {
        ItemBody::Subagent {
            result: Some(r), ..
        } if r.outcome == ToolOutcome::Success => Some(r.preview.as_str()),
        _ => None,
    });
    assert!(report.unwrap().starts_with("`parse` lexes the input"));
    // Each agent's own calls are under its card.
    let explore = chasm_model::ScopeId::Agent {
        task: chasm_model::TaskId("01a26100-aaaa-7000-8000-00000000000a".to_owned()),
    };
    let under = (p.items.iter())
        .filter(|i| i.scope == explore && matches!(i.body, ItemBody::ToolCall { .. }))
        .count();
    assert_eq!(under, 3);
    let calls: Vec<(&str, usize)> = (p.items.iter())
        .filter_map(|i| match &i.body {
            ItemBody::ToolCall {
                tool: ToolKind::Agents,
                name,
                input,
                ..
            } => Some((name.as_str(), input["names"].as_array().map_or(0, Vec::len))),
            _ => None,
        })
        .collect();
    assert_eq!(calls, [("wait", 3), ("wait", 1), ("close", 1)]);
    // The parent's turn ended; nothing it started still runs.
    assert_eq!(p.turn_ends(), [completed()]);
    assert!(
        p.live
            .tasks
            .iter()
            .all(|t| t.status != chasm_model::TaskStatus::Running)
    );
}
