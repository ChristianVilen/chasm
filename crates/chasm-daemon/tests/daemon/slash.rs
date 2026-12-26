//! The commands chasmd lists for a session before its agent reports them:
//! a real chasmd whose probes run the fake agents.

use crate::support;

use std::fs;
use std::path::{Path, PathBuf};

use chasm_model::{CommandKind, CommandSource, Harness, SessionId};
use chasm_protocol::{ActResult, Action, Created, LiveSnapshot, Topic};
use support::app::App;
use support::live::{Live, now_ns};

fn new_session(live: &Live, app: &mut App, harness: Harness, cwd: &Path) -> SessionId {
    match app.act(Action::NewSession {
        parent: None,
        harness,
        cwd: cwd.to_str().unwrap().to_owned(),
        resume: None,
        fork: false,
        ask_approvals: false,
        model: None,
        effort: None,
        mode: None,
        last_picked: false,
    }) {
        ActResult::Done {
            created: Some(Created::Session { session }),
            ..
        } => session,
        other => panic!("{other:?}\n{}", live.log()),
    }
}

fn project(live: &Live) -> PathBuf {
    let cwd = live.env.home.path().join(format!("proj-{}", now_ns()));
    fs::create_dir(&cwd).unwrap();
    // As chasmd records it.
    fs::canonicalize(cwd).unwrap()
}

/// The probes started with `dir` as their fake's directory, in order: the
/// `args`, `cwd` and `env` each started with.
fn probes(dir: &Path) -> Vec<serde_json::Value> {
    (0..)
        .map(|k| dir.join(format!("probe-record-{k}")))
        .take_while(|p| p.exists())
        .map(|p| serde_json::from_slice(&fs::read(p).unwrap()).unwrap())
        .collect()
}

/// The live snapshot once its catalog is read.
fn listed(app: &mut App, session: SessionId) -> LiveSnapshot {
    let handle = app.subscribe(Topic::Live { session });
    app.wait("the listed commands", |app| {
        app.live(handle)
            .is_some_and(|l| l.catalog.as_ref().is_some_and(|c| !c.pending))
    });
    app.live(handle).unwrap()
}

fn names(live: &LiveSnapshot) -> Vec<(CommandKind, String)> {
    live.commands()
        .iter()
        .map(|c| (c.kind, c.name.clone()))
        .collect()
}

#[test]
fn speed_consent_is_per_session_and_tier_and_survives_a_restart() {
    let mut live = Live::codex(&[]);
    let mut app = App::new(&live);
    let cwd = project(&live);
    let session = new_session(&live, &mut app, Harness::Codex, &cwd);
    let choose = |session, tier: &str, confirmed| Action::SetSpeed {
        session,
        tier: tier.into(),
        confirmed,
    };
    let rejected = ActResult::Rejected {
        reason: chasm_protocol::Rejection::Unsupported {},
    };
    let done = |r| assert!(matches!(r, ActResult::Done { .. }), "{r:?}");
    let first = listed(&mut app, session);
    assert_eq!(first.speed, Default::default());
    assert_eq!(app.act(choose(session, "priority", false)), rejected);
    assert_eq!(app.act(choose(session, "unknown", true)), rejected);
    done(app.act(choose(session, "priority", true)));
    assert_eq!(app.act(choose(session, "ultrafast", false)), rejected);
    drop(app);
    live.kill9();
    live.start();
    let mut app = App::new(&live);
    let after = listed(&mut app, session);
    assert_eq!(after.speed.tier.as_deref(), Some("priority"));
    assert_eq!(after.speed.confirmed, ["priority"]);
    done(app.act(choose(session, "default", false)));
    done(app.act(choose(session, "priority", false)));
    let other = new_session(&live, &mut app, Harness::Codex, &cwd);
    assert_eq!(listed(&mut app, other).speed, Default::default());
    assert_eq!(app.act(choose(other, "priority", false)), rejected);
    done(app.act(Action::SetModel {
        session,
        model: "gpt-6-astra".into(),
        picked: false,
    }));
    assert_eq!(app.act(choose(session, "priority", true)), rejected);
    let after = listed(&mut app, session);
    assert_eq!(after.speed.tier.as_deref(), Some("default"));
    assert_eq!(after.speed.confirmed, ["priority"]);
}

#[test]
fn fast_validation_uses_the_same_reported_configuration_as_the_index() {
    let live = Live::new(&[]);
    let mut app = App::new(&live);
    let cwd = project(&live);
    let previous = new_session(&live, &mut app, Harness::Claude, &cwd);
    let dir = cwd.join("alternate");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("settings.json"), r#"{"model":"opus"}"#).unwrap();
    live.env
        .db()
        .execute(
            "INSERT INTO claude_configs (session_id, run_id, config_dir, recorded_at) \
         VALUES (?1,'1',?2,1)",
            rusqlite::params![previous.to_string(), dir.to_str().unwrap()],
        )
        .unwrap();
    let index = app.subscribe(Topic::Index {});
    let session = new_session(&live, &mut app, Harness::Claude, &cwd);
    listed(&mut app, session);
    assert_eq!(
        app.summary(index, session)
            .unwrap()
            .defaults
            .unwrap()
            .model
            .unwrap()
            .value(),
        "opus"
    );
    assert!(matches!(
        app.act(Action::SetSpeed {
            session,
            tier: "fast".into(),
            confirmed: true
        }),
        ActResult::Done { .. }
    ));
}

#[test]
fn a_new_claude_session_lists_commands_before_its_agent_runs() {
    let live = Live::new(&[]);
    let mut app = App::new(&live);
    let cwd = project(&live);
    let session = new_session(&live, &mut app, Harness::Claude, &cwd);
    let snapshot = listed(&mut app, session);
    let commands = snapshot.commands();
    assert!(
        commands
            .iter()
            .any(|c| c.name == "release" && c.source == Some(CommandSource::Project)),
        "{commands:?}"
    );
    assert!(
        commands
            .iter()
            .any(|c| c.name == "Explore" && c.kind == CommandKind::Agent)
    );
    assert!(snapshot.state.commands.is_empty());
    assert_eq!(snapshot.model_option("opus").unwrap().speeds[0].id, "fast");
    assert!(snapshot.model_option("haiku").unwrap().speeds.is_empty());
    assert!(snapshot.state.speed.is_none());
    // Its models are those Claude lists, named and described its way;
    // `default` is the model it resolves to.
    let models: Vec<_> = (snapshot.models().iter())
        .map(|m| (m.id.as_str(), m.name.as_str(), m.default))
        .collect();
    assert_eq!(
        models,
        [
            ("opus", "Opus 5.5", true),
            ("fable", "Fable 5.2", false),
            ("sonnet", "Sonnet 5.5", false),
            ("haiku", "Haiku 5.5", false),
        ]
    );
    let haiku = snapshot.model_option("claude-haiku-5-5").unwrap();
    assert_eq!(haiku.id, "haiku");
    assert_eq!(
        haiku.description.as_deref(),
        Some("Fastest for quick answers")
    );

    // Claude was started in the session's directory only to list them: no
    // session kept, no hooks or MCP servers, and no run of chasm's.
    let probes = probes(live.fake.path());
    assert_eq!(probes.len(), 1, "{probes:?}");
    let probe = &probes[0];
    assert_eq!(probe["cwd"], cwd.to_str().unwrap());
    let args: Vec<&str> = (probe["args"].as_array().unwrap().iter())
        .map(|a| a.as_str().unwrap())
        .collect();
    for arg in [
        "--no-session-persistence",
        "--strict-mcp-config",
        "--input-format",
    ] {
        assert!(args.contains(&arg), "{args:?}");
    }
    assert_eq!(probe["env"]["CHASM_COMMAND_PROBE"], "1");
    assert_eq!(
        probe["env"][support::live::API_KEY.0],
        support::live::API_KEY.1
    );
    assert!(probe["env"].get(support::live::SENTINEL).is_none());
    assert!(probe["env"].get("CHASM_SESSION").is_none());
    assert!(!live.fake.path().join("claimed-0").exists());
    assert!(!live.fake.path().join("record-0").exists());

    // Another session in the directory takes the same list, unasked.
    let other = new_session(&live, &mut app, Harness::Claude, &cwd);
    assert_eq!(names(&listed(&mut app, other)), names(&snapshot));
    assert_eq!(probes_len(&live), 1);
}

/// Claude asked while it lists its commands tells the effort a session
/// starts on, which the session's row shows before it runs: here one its
/// settings keep for the model it starts on, which chasm can't name, and
/// for a model chosen there, the one Claude takes for that model.
#[test]
fn a_new_claude_session_shows_the_effort_claude_says_it_starts_on() {
    use chasm_protocol::Preset;
    let live = Live::new(&[]);
    fs::write(
        live.fake.path().join("settings.json"),
        r#"{"modelSettings": {"claude-haiku-5-5": {"effortLevel": "high"}}}"#,
    )
    .unwrap();
    let mut app = App::new(&live);
    let cwd = project(&live);
    let session = new_session(&live, &mut app, Harness::Claude, &cwd);
    let index = app.subscribe(Topic::Index {});
    listed(&mut app, session);
    let effort = |app: &App| {
        let defaults = app.summary(index, session)?.defaults?;
        defaults.effort
    };
    app.wait("the effort Claude starts on", |app| effort(app).is_some());
    assert_eq!(
        effort(&app),
        Some(Preset::Fallback {
            value: "high".into()
        }),
        "{}",
        live.log()
    );
    // Another model of its picker runs at the effort Claude says it takes.
    assert!(matches!(
        app.act(Action::SetModel {
            session,
            model: "fable".into(),
            picked: false,
        }),
        ActResult::Done { .. }
    ));
    app.wait("the chosen model's effort", |app| {
        effort(app)
            == Some(Preset::Fallback {
                value: "medium".into(),
            })
    });
    assert_eq!(probes_len(&live), 1);
}

fn probes_len(live: &Live) -> usize {
    probes(live.fake.path()).len()
}

#[test]
fn the_list_is_pending_until_the_probe_answers() {
    let live = Live::new(&[]);
    fs::write(
        live.fake.path().join("probe-script"),
        "await $FAKE_CLAUDE_DIR/go\n",
    )
    .unwrap();
    let mut app = App::new(&live);
    let cwd = project(&live);
    let session = new_session(&live, &mut app, Harness::Claude, &cwd);
    let handle = app.subscribe(Topic::Live { session });
    app.wait("the pending list", |app| {
        app.live(handle)
            .is_some_and(|l| l.catalog.as_ref().is_some_and(|c| c.pending))
    });
    let pending = app.live(handle).unwrap();
    assert!(pending.commands().is_empty());
    assert!(pending.commands_pending());
    fs::write(live.fake.path().join("go"), "").unwrap();
    app.wait("the list", |app| {
        app.live(handle).is_some_and(|l| !l.commands_pending())
    });
    assert!(!app.live(handle).unwrap().commands().is_empty());
}

#[test]
fn a_failed_probe_lists_the_commands_and_skills_on_disk() {
    let live = Live::new(&[]);
    fs::write(live.fake.path().join("probe-script"), "exit 1\n").unwrap();
    let mut app = App::new(&live);
    let cwd = project(&live);
    let write = |path: PathBuf, text: &str| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    write(
        cwd.join(".claude/commands/deploy.md"),
        "---\ndescription: Ship it\nargument-hint: <env>\n---\nDeploy.\n",
    );
    write(
        cwd.join(".claude/skills/lint/SKILL.md"),
        "---\nname: lint\ndescription: Lint\n---\n",
    );
    write(
        cwd.join(".claude/skills/hidden/SKILL.md"),
        "---\nuser-invocable: false\n---\n",
    );
    // fake-claude's configuration directory is the user's.
    write(
        live.fake.path().join("skills/mine/SKILL.md"),
        "---\ndescription: Mine\n---\n",
    );
    let session = new_session(&live, &mut app, Harness::Claude, &cwd);
    let snapshot = listed(&mut app, session);
    assert_eq!(
        names(&snapshot),
        [
            (CommandKind::Command, "deploy".into()),
            (CommandKind::Skill, "lint".into()),
            (CommandKind::Skill, "mine".into()),
        ]
    );
    let deploy = &snapshot.commands()[0];
    assert_eq!(deploy.argument_hint.as_deref(), Some("<env>"));
    assert_eq!(deploy.source, Some(CommandSource::Project));
}

#[test]
fn a_codex_session_lists_skills_and_custom_prompts() {
    let live = Live::codex(&[]);
    let prompts = live.codex_home().join("prompts");
    fs::create_dir_all(&prompts).unwrap();
    fs::write(
        prompts.join("review.md"),
        "---\ndescription: Review the diff\n---\nReview $ARGUMENTS\n",
    )
    .unwrap();
    let mut app = App::new(&live);
    let cwd = project(&live);
    let session = new_session(&live, &mut app, Harness::Codex, &cwd);
    let snapshot = listed(&mut app, session);
    assert_eq!(
        names(&snapshot),
        [
            (CommandKind::Skill, "lint".into()),
            (CommandKind::Skill, "notes".into()),
            (CommandKind::Command, "prompts:review".into()),
        ]
    );
    let lint = &snapshot.commands()[0];
    assert_eq!(lint.invocation(Harness::Codex), "$lint");
    assert_eq!(lint.source, Some(CommandSource::Project));
    let probes = probes(&live.codex_dir());
    assert_eq!(probes.len(), 1);
    assert_eq!(probes[0]["cwd"], cwd.to_str().unwrap());
    assert!(!live.codex_dir().join("claimed-0").exists());
}

/// A new Codex session starts at `model_reasoning_effort` of its
/// `config.toml`, else at the effort its model lists as its default.
#[test]
fn a_new_codex_session_shows_its_configured_effort_else_its_models() {
    use chasm_protocol::Preset;
    let live = Live::codex(&[]);
    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    let cwd = project(&live);
    let session = new_session(&live, &mut app, Harness::Codex, &cwd);
    let catalog = listed(&mut app, session);
    let sol = catalog.model_option("gpt-6.2-sol").unwrap();
    assert_eq!(
        sol.speeds.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        ["priority", "ultrafast"]
    );
    assert!(
        catalog
            .model_option("gpt-6-astra")
            .unwrap()
            .speeds
            .is_empty()
    );
    assert!(catalog.state.speed.is_none());
    // A second chat gets its model from the Index before subscribing to Live.
    let second = new_session(&live, &mut app, Harness::Codex, &cwd);
    let defaults = app.summary(index, second).unwrap().defaults.unwrap();
    assert_eq!(
        defaults.listed_model.as_deref().unwrap(),
        catalog.models().iter().find(|m| m.default).unwrap()
    );
    let effort = |app: &App| app.summary(index, session)?.defaults?.effort;
    let fallback = |v: &str| {
        Some(Preset::Fallback {
            value: v.to_owned(),
        })
    };
    app.wait("the default model's effort", |app| {
        effort(app) == fallback("medium")
    });
    let choose = |model: &str| Action::SetModel {
        session,
        model: model.into(),
        picked: false,
    };
    assert!(matches!(
        app.act(choose("gpt-6-astra")),
        ActResult::Done { .. }
    ));
    app.wait("the chosen model's effort", |app| {
        effort(app) == fallback("high")
    });
    let defaults = app.summary(index, session).unwrap().defaults.unwrap();
    assert_eq!(
        defaults.listed_model.as_deref().unwrap(),
        catalog.model_option("gpt-6-astra").unwrap()
    );
    fs::create_dir_all(live.codex_home()).unwrap();
    fs::write(
        live.codex_home().join("config.toml"),
        "model_reasoning_effort = \"xhigh\"\n",
    )
    .unwrap();
    // Read again as the app opens the session.
    app.subscribe(Topic::Live { session });
    app.wait("the configured effort", |app| {
        effort(app)
            == Some(Preset::Set {
                value: "xhigh".into(),
            })
    });
}

/// agy starts on its picker's last choice, read again as the session's
/// draft changes.
#[test]
fn a_new_agy_session_shows_the_level_its_picker_chose_last() {
    use chasm_protocol::Preset;
    let live = Live::agy(&[]);
    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    let cwd = project(&live);
    let settings = live.env.home.path().join(".gemini/antigravity-cli");
    fs::create_dir_all(&settings).unwrap();
    let settings = settings.join("settings.json");
    fs::write(&settings, r#"{"model": "Gemini 4 Neon (Low)"}"#).unwrap();
    let session = new_session(&live, &mut app, Harness::Agy, &cwd);
    listed(&mut app, session);
    let effort = |app: &App| app.summary(index, session)?.defaults?.effort;
    let set = |v: &str| {
        Some(Preset::Set {
            value: v.to_owned(),
        })
    };
    app.wait("the picker's level", |app| effort(app) == set("low"));
    fs::write(&settings, r#"{"model": "Gemini 4 Neon (High)"}"#).unwrap();
    let draft = Action::SetDraft {
        attachments: Vec::new(),
        session,
        text: "hi".into(),
        base_rev: chasm_protocol::DraftRev(0),
    };
    assert!(matches!(app.act(draft), ActResult::Done { .. }));
    app.wait("the picker's new level", |app| effort(app) == set("high"));
}

#[test]
fn a_pi_session_lists_its_commands_and_skills() {
    let live = Live::pi(&[]);
    let mut app = App::new(&live);
    let cwd = project(&live);
    let session = new_session(&live, &mut app, Harness::Pi, &cwd);
    let snapshot = listed(&mut app, session);
    assert_eq!(
        names(&snapshot),
        [
            (CommandKind::Command, "review".into()),
            (CommandKind::Skill, "skill:lint".into()),
        ]
    );
    // And the models a session can start on, `<provider>/<ID>`.
    let models: Vec<_> = snapshot.models().iter().map(|m| m.id.as_str()).collect();
    assert_eq!(models, ["openai/gpt-6.2-sol", "local/tiny"]);
    let probes = probes(&live.pi_dir());
    assert_eq!(probes.len(), 1);
    assert!(
        (probes[0]["args"].as_array().unwrap().iter()).any(|a| a == "--no-session"),
        "{probes:?}"
    );
}

/// agy lists its models, each with its thinking levels as efforts, from
/// `agy models`, which opens no session of agy's.
#[test]
fn an_agy_session_lists_its_models_before_its_agent_runs() {
    let live = Live::agy(&[]);
    let mut app = App::new(&live);
    let cwd = project(&live);
    let session = new_session(&live, &mut app, Harness::Agy, &cwd);
    let snapshot = listed(&mut app, session);
    let models: Vec<_> = (snapshot.models().iter())
        .map(|m| (m.id.as_str(), m.name.as_str(), m.efforts.clone()))
        .collect();
    assert_eq!(
        models,
        [
            (
                "gemini-4-neon",
                "Gemini 4 Neon",
                vec!["low".to_owned(), "high".to_owned()]
            ),
            ("gemini-pro-orchestrator", "Orchestrator (Carbon)", vec![]),
        ]
    );
    let probes = probes(&live.agy_dir());
    assert_eq!(probes.len(), 1);
    assert_eq!(probes[0]["args"], serde_json::json!(["models"]));
    assert!(!live.agy_dir().join("claimed-0").exists());
}

/// A list read before chasmd restarts is shown at once after it, in
/// another folder of the project too, while that folder's probe runs.
#[test]
fn a_list_read_before_a_restart_is_shown_at_once_in_another_folder() {
    let mut live = Live::new(&[]);
    let mut app = App::new(&live);
    let cwd = project(&live);
    fs::create_dir(cwd.join(".git")).unwrap();
    let first = new_session(&live, &mut app, Harness::Claude, &cwd);
    let read = listed(&mut app, first);
    assert!(!read.commands().is_empty());
    drop(app);
    live.kill9();
    live.start();

    fs::write(
        live.fake.path().join("probe-script"),
        "await $FAKE_CLAUDE_DIR/go\n",
    )
    .unwrap();
    let mut app = App::new(&live);
    let folder = cwd.join("sub");
    fs::create_dir(&folder).unwrap();
    let session = new_session(&live, &mut app, Harness::Claude, &folder);
    let handle = app.subscribe(Topic::Live { session });
    app.wait("the catalog", |app| {
        app.live(handle).is_some_and(|l| l.catalog.is_some())
    });
    let shown = app.live(handle).unwrap();
    assert!(shown.commands_pending());
    assert_eq!(shown.commands(), read.commands());
    // Claude's models, as it named them, before its probe here answers.
    assert_eq!(shown.models(), read.models());
    assert_eq!(shown.model_option("fable").unwrap().name, "Fable 5.2");
    fs::write(live.fake.path().join("go"), "").unwrap();
    let after = listed(&mut app, session);
    assert_eq!(after.commands(), read.commands());
}
