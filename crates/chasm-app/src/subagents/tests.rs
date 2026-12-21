use chasm_model::{Harness, StepCounts, StepMark, SubagentPhase};
use chasm_protocol::{Action, SessionId};

use super::fixtures::{self, LEAD, NOW_MS, Scene, State, one, task_id, three};
use super::status::{Tone, lead_name};
use super::tape::tape_tip;
use super::*;

fn session() -> SessionId {
    format!("{:026}", 7).parse().unwrap()
}

fn all(scene: &Scene) -> Vec<Subagent> {
    subagents(Some(&scene.live), &scene.rows)
}

/// What a status says: its text, what follows quieter, and its tone.
type Said = Option<(String, Option<String>, Tone)>;

/// The crew of a session from its `Index` row alone.
fn of_row(summary: &chasm_protocol::SessionSummary) -> Crew {
    Crew::of_parts(
        super::status::lead_name(summary.model.as_deref(), summary.harness),
        super::status::lead_busy(&summary.status, summary.clock.as_ref()),
        &summary.subagents,
        summary.harness,
    )
}

/// What the status says, from live state and from the `Index` row alone.
fn said(scene: &Scene) -> [Said; 2] {
    let of = |s: Option<Status>| s.map(|s| (s.text, s.also, s.tone));
    [
        of(Crew::of_live(&scene.live, LEAD, Harness::Claude).status()),
        of(of_row(&scene.summary(session())).status()),
    ]
}

#[test]
fn the_status_names_who_works_and_who_waits() {
    let run = |text: &str, also: Option<&str>| {
        Some((text.to_owned(), also.map(str::to_owned), Tone::Run))
    };
    let wait = |text: &str, also: Option<&str>| {
        Some((text.to_owned(), also.map(str::to_owned), Tone::Wait))
    };
    let mut unnamed = one(State::Working);
    unnamed.live.tasks[0].model = None;
    let on_lead = |scene: Scene| {
        let mut scene = scene;
        scene.live.tasks[0].model = Some(fixtures::LEAD_MODEL.into());
        scene
    };
    let cases: Vec<(&str, Scene, Said)> = vec![
        (
            "lead idle, one working",
            one(State::Working),
            run("Sonnet 5.5 working", Some("Fable 5.2 idle")),
        ),
        (
            "lead busy, one working",
            one(State::Working).lead_busy(),
            run("Fable 5.2 and Sonnet 5.5 working", None),
        ),
        (
            "three, lead idle",
            {
                let mut s = three();
                s.live.open_requests.clear();
                s
            },
            run("3 agents working", Some("Fable 5.2 idle")),
        ),
        (
            "three, lead busy",
            {
                let mut s = three().lead_busy();
                s.live.open_requests.clear();
                s
            },
            run("Fable 5.2 and 3 agents working", None),
        ),
        (
            "one needs approval",
            one(State::NeedsApproval),
            wait("Sonnet 5.5 needs approval", None),
        ),
        (
            "approval over a busy lead and others working",
            three().lead_busy(),
            wait("Haiku 5.5 needs approval", Some("2 more working")),
        ),
        (
            "two need approval, one working",
            {
                let mut s = three();
                s.live.open_requests.push(fixtures::approval("c"));
                s
            },
            wait("2 agents need approval", Some("1 more working")),
        ),
        (
            "no model named",
            unnamed,
            run("Agent working", Some("Fable 5.2 idle")),
        ),
        (
            "lead idle, one on the lead's model",
            on_lead(one(State::Working)),
            run("1 agent working", Some("Fable 5.2 idle")),
        ),
        (
            "lead busy, one on the lead's model",
            on_lead(one(State::Working).lead_busy()),
            run("Fable 5.2 and 1 agent working", None),
        ),
        (
            "one on the lead's model needs approval",
            on_lead(one(State::NeedsApproval)),
            wait("1 agent needs approval", None),
        ),
        (
            "none",
            Scene {
                live: Default::default(),
                rows: Vec::new(),
            },
            None,
        ),
        ("only finished", one(State::Finished), None),
        ("only starting", one(State::Starting), None),
    ];
    for (name, scene, expected) in cases {
        let [live, summary] = said(&scene);
        assert_eq!(live, expected, "{name}, from live state");
        assert_eq!(summary, expected, "{name}, from the Index row");
    }
}

#[test]
fn a_session_with_no_subagent_reads_as_before() {
    let mut scene = one(State::Working);
    scene.live.tasks.clear();
    // A background command is not a subagent.
    scene.live.tasks.push(chasm_model::TaskState::started(
        task_id("bash"),
        chasm_model::TaskKind::Bash,
        "pnpm dev",
    ));
    let crew = Crew::of_live(&scene.live, LEAD, Harness::Claude);
    assert_eq!(crew.status(), None);
    let summary = scene.summary(session());
    assert!(summary.subagents.is_empty());
    assert_eq!(of_row(&summary).status(), None);
}

#[test]
fn the_status_opens_the_agent_it_names() {
    let opens = |scene: &Scene| {
        Crew::of_live(&scene.live, LEAD, Harness::Claude)
            .status()
            .unwrap()
            .opens
    };
    assert_eq!(opens(&one(State::Working)), Some(task_id("a")));
    assert_eq!(opens(&three()), Some(task_id("b")));
    // "3 agents working" and a busy lead's company name no one agent.
    let mut working = three();
    working.live.open_requests.clear();
    assert_eq!(opens(&working), None);
    assert_eq!(opens(&one(State::Working).lead_busy()), None);
    // A harness that keeps no subagent transcript has none to open.
    let pi = Crew::of_live(&one(State::Working).live, LEAD, Harness::Pi);
    assert_eq!(pi.status().unwrap().opens, None);
}

#[test]
fn the_lead_is_named_by_its_model_else_its_harness() {
    let mut summary = one(State::Working).summary(session());
    assert_eq!(lead_name(summary.model.as_deref(), summary.harness), LEAD);
    summary.model = None;
    assert_eq!(
        lead_name(summary.model.as_deref(), summary.harness),
        "Claude Code"
    );
}

#[test]
fn every_state_reads_from_its_parts() {
    for state in State::ALL {
        let scene = one(state);
        let agents = all(&scene);
        assert_eq!(agents.len(), 1, "{state:?}");
        let agent = &agents[0];
        let phase = match state {
            State::Starting => SubagentPhase::Starting,
            State::Working => SubagentPhase::Working,
            State::NeedsApproval => SubagentPhase::NeedsApproval,
            State::Finished => SubagentPhase::Finished,
            State::Failed => SubagentPhase::Failed,
            State::Stopped => SubagentPhase::Stopped,
        };
        assert_eq!(agent.phase, phase, "{state:?}");
        assert_eq!(agent.name(), "Sonnet 5.5", "{state:?}");
        assert_eq!(agent.title, "Implement redesigned question cards");
        assert_eq!(agent.launch, Some(fixtures::launch_id("a")));
        assert_eq!(agent.openable, state != State::Starting, "{state:?}");
        assert_eq!(agent.agent_type.as_deref(), Some("general-purpose"));
        match state {
            State::Starting => {
                // A launch with no task yet is known by its own ID.
                assert_eq!(agent.step_count(), None);
            }
            State::Working | State::NeedsApproval => {
                assert_eq!(agent.activity.as_deref(), Some("Editing dock.rs"));
                assert_eq!(agent.step_count(), Some(14));
                assert_eq!(agent.tokens, Some(48_200));
                assert_eq!(agent.elapsed_text(NOW_MS).as_deref(), Some("2m 30s"));
                assert_eq!(agent.report, None);
            }
            State::Finished | State::Failed | State::Stopped => {
                assert_eq!(agent.activity, None, "{state:?}: no activity once ended");
                assert_eq!(agent.report, Some(fixtures::report_id("a")));
                // Ended, it stops counting.
                assert_eq!(agent.elapsed_text(NOW_MS * 2).as_deref(), Some("2m 00s"));
                assert_eq!(agent.stats.file_count(), Some(2));
                assert_eq!(agent.stats.lines(), Some((45, 8)));
                assert_eq!(agent.tape.total(), 14);
            }
        }
        // The launch acknowledgement is never a report.
        assert!(
            (agent.report_text.as_deref()).is_none_or(|t| !t.contains("Async agent launched")),
            "{state:?}"
        );
    }
    assert_eq!(
        all(&one(State::Finished))[0].report_text.as_deref(),
        Some("Redesigned the question cards.\n\nThe picker now shares one card.")
    );
    assert_eq!(all(&one(State::Stopped))[0].report_text, None);
}

#[test]
fn a_launch_still_being_written_is_listed_without_a_task() {
    let scene = one(State::Starting);
    let agents = all(&scene);
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].task, None);
    assert_eq!(agents[0].phase, SubagentPhase::Starting);
    // Nothing to open until its task is known.
    assert!(!agents[0].openable);
    let launch = &scene.rows[1].item;
    assert_eq!(
        of_launch(launch, Some(&scene.live), &scene.rows),
        Some(agents[0].clone())
    );
}

#[test]
fn a_launch_not_yet_told_its_task_joins_the_task_naming_it() {
    // The task has started; the launch item still says it hasn't.
    let mut scene = one(State::Working);
    scene.rows[1] = one(State::Starting).rows[1].clone();
    let agents = all(&scene);
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].task, Some(task_id("a")));
    assert_eq!(agents[0].launch, Some(fixtures::launch_id("a")));
    assert_eq!(agents[0].phase, SubagentPhase::Working);
    let launch = &scene.rows[1].item;
    assert_eq!(
        of_launch(launch, Some(&scene.live), &scene.rows),
        Some(agents[0].clone())
    );
    assert_eq!(
        find(Some(&scene.live), &scene.rows, &task_id("a")),
        Some(agents[0].clone())
    );
}

#[test]
fn a_card_reads_its_agent_from_its_launch() {
    let scene = one(State::Finished);
    let launch = &scene.rows[1].item;
    let agent = of_launch(launch, Some(&scene.live), &scene.rows).unwrap();
    assert_eq!(agent, all(&scene)[0]);
    assert_eq!(
        of_launch(&scene.rows[0].item, Some(&scene.live), &scene.rows),
        None
    );
}

#[test]
fn an_unloaded_launch_still_lists_its_agent() {
    let scene = one(State::Working).launch_unloaded();
    let agent = find(Some(&scene.live), &scene.rows, &task_id("a")).unwrap();
    assert_eq!(agent.phase, SubagentPhase::Working);
    assert_eq!(agent.name(), "Sonnet 5.5");
    assert_eq!(agent.title, "Implement redesigned question cards");
    assert_eq!(agent.launch, Some(fixtures::launch_id("a")));
    assert!(agent.openable);
    assert_eq!(agent.prompt, None);
    assert_eq!(agent.tape.total(), 14);

    // Ended, and its run gone: its report still says who it was.
    let scene = one(State::Finished).launch_unloaded().next_run();
    let agent = find(Some(&scene.live), &scene.rows, &task_id("a")).unwrap();
    assert_eq!(agent.phase, SubagentPhase::Finished);
    assert_eq!(agent.name(), "Sonnet 5.5");
    assert_eq!(agent.launch, Some(fixtures::launch_id("a")));
    assert_eq!(agent.tape.total(), 14);
    assert_eq!(agent.stats.file_count(), Some(2));
}

#[test]
fn a_report_outranks_a_task_still_running() {
    // The live state lags the timeline: the report has landed, the task
    // still says it runs.
    let mut scene = one(State::Finished);
    scene.live = one(State::Working).live;
    let agent = &all(&scene)[0];
    assert_eq!(agent.phase, SubagentPhase::Finished);
    assert!(!agent.is_live());
}

#[test]
fn three_list_in_the_order_they_started() {
    let scene = three();
    let names: Vec<String> = all(&scene).iter().map(Subagent::name).collect();
    assert_eq!(names, ["Sonnet 5.5", "Haiku 5.5", "Agent"]);
    assert!(all(&scene).iter().all(Subagent::is_live));
    assert!(!all(&one(State::Finished))[0].is_live());
}

#[test]
fn the_tape_marks_the_step_under_way_and_the_one_waiting() {
    let working = &all(&one(State::Working))[0];
    assert_eq!(working.tape.marks.last().unwrap().1, StepMark::Current);
    let asking = &all(&one(State::NeedsApproval))[0];
    assert_eq!(asking.tape.marks.last().unwrap().1, StepMark::Waiting);
    let failed = &all(&one(State::Failed))[0];
    assert_eq!(failed.tape.marks.last().unwrap().1, StepMark::Failed);
    let finished = &all(&one(State::Finished))[0];
    assert!(finished.tape.marks.iter().all(|m| m.1 == StepMark::Done));
}

#[test]
fn the_tape_tip_counts_every_kind() {
    let agent = &all(&one(State::Working))[0];
    assert_eq!(
        tape_tip(&agent.tape.counts, agent.tape.total()),
        "14 steps: 8 read or searched, 4 edited, 2 ran. Tall ticks are edits, red ones failed."
    );
    assert_eq!(tape_tip(&StepCounts::default(), 0), "No steps yet");
    let one_edit = StepCounts {
        edit: 1,
        ..Default::default()
    };
    assert_eq!(
        tape_tip(&one_edit, 1),
        "1 step: 0 read or searched, 1 edited, 0 ran. Tall ticks are edits, red ones failed."
    );
}

#[test]
fn the_compact_tape_takes_the_latest_steps() {
    let mut scene = one(State::Working);
    let kinds = vec![chasm_model::StepKind::Read; 40];
    scene.live.tasks[0].tape = fixtures::tape(&kinds, chasm_model::StepState::Running);
    let agent = &all(&scene)[0];
    let last = agent.tape.last(COMPACT_TICKS);
    assert_eq!(last.len(), COMPACT_TICKS);
    assert_eq!(last.last().unwrap().1, StepMark::Current);
}

#[test]
fn stop_names_the_session_run_and_provider_task() {
    let scene = one(State::Working);
    let task = task_id("a");
    assert_eq!(
        stop_action(session(), Harness::Claude, &scene.live, &task),
        Some(Action::StopTask {
            session: session(),
            run: fixtures::RUN,
            task: task.clone(),
        })
    );
    // A harness that can't stop a task, an ended agent, another run.
    assert_eq!(
        stop_action(session(), Harness::Codex, &scene.live, &task),
        None
    );
    let ended = one(State::Finished);
    assert_eq!(
        stop_action(session(), Harness::Claude, &ended.live, &task),
        None
    );
    let later = one(State::Working).next_run();
    assert_eq!(
        stop_action(session(), Harness::Claude, &later.live, &task),
        None
    );
}

#[test]
fn a_detached_child_is_one_subagent_that_opens_its_own_transcript() {
    let scene = fixtures::detached(chasm_model::ChildStatus::Working, &["Halfway there."]);
    let agents = all(&scene);
    assert_eq!(agents.len(), 1, "{agents:#?}");
    let agent = &agents[0];
    assert_eq!(agent.task, Some(TaskId::detached("c2")));
    assert!(agent.openable && agent.is_live());
    assert_eq!(agent.launch.as_ref(), Some(&scene.rows[1].item.id));
    assert_eq!(agent.model.as_deref(), Some("gemini-4-neon-high"));
    assert_eq!(agent.step_count(), Some(6));
    // Its tape is its task's, the latest step under way.
    assert_eq!(agent.tape.total(), 6);
    assert_eq!(
        agent.tape.marks.last().map(|&(_, m)| m),
        Some(chasm_model::StepMark::Current),
        "{:?}",
        agent.tape
    );
    // Timed from its launch, which its own record of its start follows.
    assert_eq!(agent.started_ms, Some(fixtures::STARTED_MS));
    // Its call's acknowledgement and a message on its way aren't its report.
    assert_eq!(agent.report_text, None);
    // Its card is the same subagent.
    assert_eq!(
        of_launch(&scene.rows[1].item, Some(&scene.live), &scene.rows).as_ref(),
        Some(agent)
    );
}

#[test]
fn a_settled_detached_child_reports_its_last_message_and_still_opens() {
    let scene = fixtures::detached(
        chasm_model::ChildStatus::Idle,
        &["Halfway.", "  Found 412 files.  "],
    );
    let agents = all(&scene);
    assert_eq!(agents.len(), 1, "{agents:#?}");
    let agent = &agents[0];
    assert_eq!(agent.phase, chasm_model::SubagentPhase::Finished);
    assert_eq!(agent.task, Some(TaskId::detached("c2")));
    assert!(agent.openable);
    assert_eq!(agent.report_text.as_deref(), Some("Found 412 files."));
    assert_eq!(agent.elapsed_ms(i64::MAX), Some(61_000));
    // With no task left, its tape is the one its work keeps.
    assert_eq!(agent.tape.total(), 6);
    assert_eq!(agent.tape.counts.read, 3);
    assert!(
        (agent.tape.marks.iter()).all(|&(_, m)| m == chasm_model::StepMark::Done),
        "{:?}",
        agent.tape
    );
    // One whose work isn't known yet is its launch alone, with nothing
    // to open.
    let mut unknown = scene.clone();
    unknown.live.children.clear();
    let agents = all(&unknown);
    assert_eq!(agents.len(), 1);
    assert!(agents[0].task.is_none() && !agents[0].openable);
}

#[test]
fn a_resolved_model_wins_over_the_one_asked_for() {
    let mut scene = one(State::Working);
    scene.live.tasks[0].model = Some("claude-sonnet-5-5".into());
    let before = &all(&scene.clone().launch_unloaded())[0];
    let after = &all(&scene)[0];
    // The launch asked for "sonnet"; the task says what it runs on.
    assert_eq!(after.model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(before.model, after.model);
    // Asked for alone, the request names it.
    scene.live.tasks[0].model = None;
    assert_eq!(all(&scene)[0].model.as_deref(), Some("sonnet"));
}

/// A launch that got a result of its own before its task named it is
/// not the task's when the task's report doesn't name it: the reducer
/// keeps them apart, and so does every surface.
#[test]
fn a_launch_with_its_own_result_the_report_doesnt_name_stays_apart() {
    let mut scene = one(State::Finished);
    let ItemBody::SubagentReport { launch, .. } = &mut scene.rows[2].item.body else {
        unreachable!()
    };
    *launch = None;
    let ItemBody::Subagent {
        task,
        result,
        agent,
        ..
    } = &mut scene.rows[1].item.body
    else {
        unreachable!()
    };
    *task = None;
    agent.report = None;
    let result = result.as_mut().unwrap();
    result.outcome = chasm_model::ToolOutcome::Error;
    result.preview = "its own answer".into();
    let agents = all(&scene);
    assert_eq!(agents.len(), 2, "{agents:?}");
    let reported = find(Some(&scene.live), &scene.rows, &task_id("a")).unwrap();
    assert_eq!(reported.launch, None);
    assert_eq!(reported.phase, SubagentPhase::Finished);
    // Its transcript is still its own to open.
    assert!(reported.openable);
    let launch = &scene.rows[1].item;
    let card = of_launch(launch, Some(&scene.live), &scene.rows).unwrap();
    assert_eq!(card.task, None);
    assert_eq!(card.report, None);
    assert_eq!(card.phase, SubagentPhase::Failed);
    assert_ne!(card.report_text.as_deref(), reported.report_text.as_deref());
}

/// A report that names its launch names the only one: another launch
/// its task names is not the subagent's.
#[test]
fn a_report_naming_its_launch_claims_no_other() {
    let scene = one(State::Finished);
    let mut other = one(State::Starting).rows[1].item.clone();
    other.id = ItemId::user("other");
    let mut live = scene.live.clone();
    live.tasks[0].item = Some(other.id.clone());
    let card = of_launch(&other, Some(&live), &scene.rows).unwrap();
    assert_eq!(card.task, None);
    assert_eq!(card.phase, SubagentPhase::Starting);
}

#[test]
fn a_report_claims_a_launch_not_yet_told_its_task() {
    let mut scene = one(State::Finished);
    scene.rows[1] = one(State::Starting).rows[1].clone();
    let agents = all(&scene);
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0].phase, SubagentPhase::Finished);
    assert!(agents[0].prompt.is_some());
    let launch = &scene.rows[1].item;
    assert_eq!(
        of_launch(launch, Some(&scene.live), &scene.rows),
        Some(agents[0].clone())
    );
    // Its run gone too.
    let scene = scene.next_run();
    assert_eq!(all(&scene).len(), 1);
    assert!(
        find(Some(&scene.live), &scene.rows, &task_id("a"))
            .unwrap()
            .prompt
            .is_some()
    );
}

#[test]
fn an_agy_subagent_is_named_by_the_model_its_variant_is_of() {
    let neon = chasm_model::ModelOption {
        description: None,
        resolved: None,
        id: "gemini-4-neon".to_owned(),
        name: "Gemini 4 Neon".to_owned(),
        efforts: vec!["medium".to_owned(), "high".to_owned()],
        provider: None,
        default: false,
        default_effort: None,
        speeds: Vec::new(),
    };
    let options = [neon];
    assert_eq!(
        model_name_in("gemini-4-neon-medium", Harness::Agy, &options),
        "Gemini 4 Neon"
    );
    // Only agy names an effort as a model of its own.
    assert_eq!(
        model_name_in("gemini-4-neon-medium", Harness::Codex, &options),
        chasm_model::model_short_name("gemini-4-neon-medium")
    );
    let mut scene = one(State::Working);
    scene.live.tasks[0].model = Some("gemini-4-neon-medium".into());
    let crew = Crew::of_live(&scene.live, "Gemini 4 Neon", Harness::Agy);
    assert_eq!(crew.members[0].name, "gemini-4-neon-medium");
    let crew = crew.named_in(Harness::Agy, &options);
    assert_eq!(crew.status().unwrap().text, "1 agent working");
    let mut agent = all(&scene).remove(0);
    agent.name_model(Harness::Agy, &options);
    assert_eq!(agent.name(), "Gemini 4 Neon");
    // The level its ID names is the effort it runs at, on its model's scale.
    assert_eq!(agent.effort.as_deref(), Some("medium"));
    assert_eq!(agent.efforts, ["medium", "high"]);
    // Launch details still say what the provider called it.
    assert_eq!(agent.model.as_deref(), Some("gemini-4-neon-medium"));
}

#[test]
fn a_listed_name_is_kept_whole_as_the_leads_is() {
    let opus = chasm_model::ModelOption {
        description: None,
        resolved: None,
        id: "claude-opus-5-5".to_owned(),
        name: "Claude Opus 5.5".to_owned(),
        efforts: vec!["low".to_owned(), "high".to_owned()],
        provider: None,
        default: false,
        default_effort: None,
        speeds: Vec::new(),
    };
    let options = [opus];
    let mut scene = one(State::Working);
    scene.live.tasks[0].model = Some("claude-opus-5-5-high".into());
    let crew = Crew::of_live(&scene.live, "Claude Opus 5.5", Harness::Agy)
        .named_in(Harness::Agy, &options);
    assert_eq!(crew.status().unwrap().text, "1 agent working");
    let mut agent = all(&scene).remove(0);
    agent.name_model(Harness::Agy, &options);
    assert_eq!(agent.name(), "Claude Opus 5.5");
    // A harness that reports its models names a listed one by its name.
    assert_eq!(
        model_name_in("claude-opus-5-5", Harness::Codex, &options),
        "Claude Opus 5.5"
    );
}

#[test]
fn an_exact_model_outranks_an_effort_of_an_earlier_one() {
    let option = |id: &str, name: &str, efforts: &[&str]| chasm_model::ModelOption {
        description: None,
        resolved: None,
        id: id.to_owned(),
        name: name.to_owned(),
        efforts: efforts.iter().map(|e| (*e).to_owned()).collect(),
        provider: None,
        default: false,
        default_effort: None,
        speeds: Vec::new(),
    };
    let options = [
        option("gemini-4-neon", "Gemini 4 Neon", &["medium"]),
        option("gemini-4-neon-pro", "Gemini 4 Neon Pro", &[]),
    ];
    assert_eq!(
        model_variant("gemini-4-neon-pro", &options),
        ("Gemini 4 Neon Pro".to_owned(), None)
    );
}

#[test]
fn its_clock_runs_on_from_its_launch_once_its_task_arrives() {
    // The task tells a start later than its launch began to stream.
    let starting = one(State::Starting);
    let mut working = one(State::Working);
    working.rows[1] = starting.rows[1].clone();
    working.live.tasks[0].started_ms = Some(fixtures::STARTED_MS + 8_000);
    let before = all(&starting)[0].elapsed_ms(NOW_MS).unwrap();
    let after = all(&working)[0].elapsed_ms(NOW_MS).unwrap();
    assert_eq!(after, before);
    assert_eq!(all(&working)[0].started_ms, Some(fixtures::STARTED_MS));
}

/// The effort a subagent's launch names is the one it runs at, unless its
/// model, as its session lists it, takes none; with none named there is
/// none to show.
#[test]
fn a_subagent_runs_at_the_effort_its_launch_names() {
    let option = |id: &str, efforts: &[&str]| chasm_model::ModelOption {
        description: None,
        resolved: None,
        id: id.to_owned(),
        name: id.to_owned(),
        efforts: efforts.iter().map(|e| (*e).to_owned()).collect(),
        provider: None,
        default: false,
        default_effort: None,
        speeds: Vec::new(),
    };
    let options = [
        option("gpt-6-astra", &["low", "high", "xhigh"]),
        option("gpt-6-mini", &[]),
    ];
    let named = |harness: Harness, model: &str, effort: Option<&str>| {
        let mut scene = one(State::Working);
        scene.live.tasks[0].model = Some(model.into());
        let ItemBody::Subagent { agent, .. } = &mut scene.rows[1].item.body else {
            unreachable!()
        };
        agent.effort = effort.map(str::to_owned);
        let mut agent = all(&scene).remove(0);
        agent.name_model(harness, &options);
        agent
    };
    let astra = named(Harness::Codex, "gpt-6-astra", Some("xhigh"));
    assert_eq!(astra.effort.as_deref(), Some("xhigh"));
    assert_eq!(astra.efforts, ["low", "high", "xhigh"]);
    assert_eq!(
        named(Harness::Codex, "gpt-6-mini", Some("high")).effort,
        None
    );
    assert_eq!(named(Harness::Codex, "gpt-6-astra", None).effort, None);
    // A model the session doesn't list keeps what its launch named, with
    // no scale to draw it on.
    let unlisted = named(Harness::Codex, "gpt-6-nova", Some("low"));
    assert_eq!(unlisted.effort.as_deref(), Some("low"));
    assert!(unlisted.efforts.is_empty());
    // Claude's are the efforts of the model it lists, by alias or by the
    // ID that resolves from it.
    let claude = one(State::Working).live.models;
    let mut agent = all(&one(State::Working)).remove(0);
    agent.model = Some("claude-sonnet-5-5".into());
    agent.effort = Some("max".into());
    agent.name_model(Harness::Claude, &claude);
    assert_eq!(agent.name(), "Sonnet 5.5");
    assert_eq!(agent.effort.as_deref(), Some("max"));
    assert_eq!(agent.efforts, Harness::Claude.efforts());
}
