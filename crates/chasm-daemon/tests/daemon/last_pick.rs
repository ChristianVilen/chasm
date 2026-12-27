//! New chats start with the model and effort the user last picked in the app:
//! a real chasmd whose probes run the fake agents.

use crate::support;

use std::fs;
use std::path::{Path, PathBuf};

use chasm_client::TopicHandle;
use chasm_model::{Harness, SessionId, TurnState};
use chasm_protocol::{ActResult, Action, Created, SendMode, StartPick, Topic};
use support::app::App;
use support::live::{Live, now_ns};
use support::wait_until;

fn dir(live: &Live) -> PathBuf {
    let cwd = live.env.home.path().join(format!("proj-{}", now_ns()));
    fs::create_dir(&cwd).unwrap();
    fs::canonicalize(cwd).unwrap()
}

/// A new session: a chat the user opens with `last_picked`, else one the CLI
/// starts.
fn new(live: &Live, app: &mut App, harness: Harness, cwd: &Path, last_picked: bool) -> SessionId {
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
        last_picked,
    }) {
        ActResult::Done {
            created: Some(Created::Session { session }),
            ..
        } => session,
        other => panic!("{other:?}\n{}", live.log()),
    }
}

/// Waits until the agent's list of models for `session` is in.
fn listed(app: &mut App, session: SessionId) {
    let handle = app.subscribe(Topic::Live { session });
    app.wait("the listed models", |app| {
        app.live(handle)
            .is_some_and(|l| l.catalog.as_ref().is_some_and(|c| !c.pending))
    });
}

fn act(app: &mut App, action: Action) {
    let result = app.act(action);
    assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
}

fn model(app: &mut App, session: SessionId, model: &str, picked: bool) {
    act(
        app,
        Action::SetModel {
            session,
            model: model.into(),
            picked,
        },
    );
}

fn effort(app: &mut App, session: SessionId, effort: &str, picked: bool) {
    act(
        app,
        Action::SetEffort {
            session,
            effort: effort.into(),
            picked,
        },
    );
}

/// The model and effort the composer shows as chosen for `session`.
fn chosen(
    app: &mut App,
    index: TopicHandle,
    session: SessionId,
) -> (Option<String>, Option<String>) {
    app.wait("the row", |app| app.summary(index, session).is_some());
    let row = app.summary(index, session).unwrap();
    (row.model, row.effort)
}

fn some(model: &str, effort: &str) -> (Option<String>, Option<String>) {
    (Some(model.into()), Some(effort.into()))
}

const NONE: (Option<String>, Option<String>) = (None, None);

#[test]
fn a_new_chat_starts_with_the_last_pick_in_any_project_and_after_a_restart() {
    let mut live = Live::new(&[]);
    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    let (here, there) = (dir(&live), dir(&live));
    let first = new(&live, &mut app, Harness::Claude, &here, true);
    listed(&mut app, first);
    // Before any pick, Claude's own settings decide.
    assert_eq!(chosen(&mut app, index, first), NONE);

    model(&mut app, first, "sonnet", true);
    effort(&mut app, first, "high", true);
    for cwd in [&here, &there] {
        let chat = new(&live, &mut app, Harness::Claude, cwd, true);
        assert_eq!(chosen(&mut app, index, chat), some("sonnet", "high"));
        // Not one `chasm agent new` starts without a model.
        let worker = new(&live, &mut app, Harness::Claude, cwd, false);
        assert_eq!(chosen(&mut app, index, worker), NONE);
    }
    // Nor does a model chosen for an agent change what is remembered.
    let worker = new(&live, &mut app, Harness::Claude, &here, false);
    model(&mut app, worker, "fable", false);
    effort(&mut app, worker, "max", false);
    // Nor an effort the user gives that worker, whose model isn't theirs.
    effort(&mut app, worker, "low", true);

    drop(app);
    live.kill9();
    live.start();
    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    let chat = new(&live, &mut app, Harness::Claude, &here, true);
    listed(&mut app, chat);
    assert_eq!(chosen(&mut app, index, chat), some("sonnet", "high"));

    // Another model of the user's takes the effort along.
    model(&mut app, chat, "fable", true);
    let next = new(&live, &mut app, Harness::Claude, &there, true);
    assert_eq!(chosen(&mut app, index, next), some("fable", "high"));
    // Claude's default again, by the ID its settings might name.
    fs::write(
        live.fake.path().join("settings.json"),
        r#"{"model": "claude-opus-5-5"}"#,
    )
    .unwrap();
    model(&mut app, next, "opus", true);
    let next = new(&live, &mut app, Harness::Claude, &here, true);
    assert_eq!(chosen(&mut app, index, next).0, None);
    // So a later edit of them counts.
    fs::write(
        live.fake.path().join("settings.json"),
        r#"{"model": "haiku"}"#,
    )
    .unwrap();
    let next = new(&live, &mut app, Harness::Claude, &here, true);
    assert_eq!(chosen(&mut app, index, next), NONE);
    let defaults = app.summary(index, next).unwrap().defaults.unwrap();
    assert_eq!(defaults.model.unwrap().value(), "haiku");
}

#[test]
fn codex_keeps_its_own_pick_which_a_change_of_harness_takes() {
    let live = Live::codex(&[]);
    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    let cwd = dir(&live);
    let first = new(&live, &mut app, Harness::Codex, &cwd, true);
    listed(&mut app, first);
    model(&mut app, first, "gpt-6-astra", true);
    effort(&mut app, first, "xhigh", true);
    let next = new(&live, &mut app, Harness::Codex, &cwd, true);
    assert_eq!(chosen(&mut app, index, next), some("gpt-6-astra", "xhigh"));

    // Not Claude's, whose chat says what a change to Codex chooses.
    let claude = new(&live, &mut app, Harness::Claude, &cwd, true);
    assert_eq!(chosen(&mut app, index, claude), NONE);
    let others = app.summary(index, claude).unwrap().defaults.unwrap().others;
    let codex = others.iter().find(|(h, _)| *h == Harness::Codex).unwrap();
    assert_eq!(
        codex.1.picked,
        Some(StartPick {
            model: Some("gpt-6-astra".into()),
            effort: Some("xhigh".into()),
        })
    );
    let change = Action::SetHarness {
        session: claude,
        harness: Harness::Codex,
    };
    act(&mut app, change);
    assert_eq!(
        chosen(&mut app, index, claude),
        some("gpt-6-astra", "xhigh")
    );

    // The effort its model runs at by default, then its default model.
    effort(&mut app, next, "high", true);
    let next = new(&live, &mut app, Harness::Codex, &cwd, true);
    assert_eq!(
        chosen(&mut app, index, next),
        (Some("gpt-6-astra".into()), None)
    );
    model(&mut app, next, "gpt-6.2-sol", true);
    let next = new(&live, &mut app, Harness::Codex, &cwd, true);
    assert_eq!(chosen(&mut app, index, next), NONE);
}

/// Remembers `model` at high effort for Claude, as an earlier chasmd whose
/// Claude still listed it left it.
fn remembered(live: &Live, model: &str) {
    live.env
        .db()
        .execute(
            "INSERT INTO last_picks (profile_id, harness, model, effort, effort_of) \
             VALUES ('default', 'claude', ?1, 'high', ?1)",
            [model],
        )
        .unwrap();
}

#[test]
fn a_model_claude_no_longer_lists_gives_way_to_its_default() {
    let live = Live::new(&["### respond", "### respond"]);
    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    remembered(&live, "gone");
    // What Claude lists isn't known yet: the chat waits for it.
    let chat = new(&live, &mut app, Harness::Claude, &dir(&live), true);
    assert_eq!(chosen(&mut app, index, chat), some("gone", "high"));
    // Sent before the list is in, it still starts on the default, as shown.
    let send = |session| Action::Send {
        session,
        text: "hi".into(),
        attachments: Vec::new(),
        mode: SendMode::Queue,
        consumes_draft_rev: None,
        from: None,
        no_report: false,
    };
    let turn = |session: SessionId| {
        wait_until("the turn to end", || {
            let state = live.live_state(&session.to_string());
            state.turn == TurnState::Idle {} && state.last_turn.is_some_and(|t| t.n == 1)
        });
        live.live_state(&session.to_string()).model
    };
    act(&mut app, send(chat));
    let default = turn(chat);
    assert!(default.as_deref().is_some_and(|m| m != "gone"));
    app.wait("the default shown", |app| {
        app.summary(index, chat)
            .is_some_and(|s| s.model.is_none() && s.effort.is_none())
    });

    // Once listed, a new chat starts so at once. The pick stays remembered.
    let chat = new(&live, &mut app, Harness::Claude, &dir(&live), true);
    assert_eq!(chosen(&mut app, index, chat), NONE);
    let kept: i64 = (live.env.db())
        .query_row("SELECT count(*) FROM last_picks", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, 1);

    // One it lists is what the agent runs.
    model(&mut app, chat, "haiku", true);
    let chat = new(&live, &mut app, Harness::Claude, &dir(&live), true);
    assert_eq!(chosen(&mut app, index, chat).0.as_deref(), Some("haiku"));
    act(&mut app, send(chat));
    assert_eq!(turn(chat).as_deref(), Some("claude-haiku-5-5"));
}

#[test]
fn a_list_that_arrives_without_the_model_changes_the_blank_chat() {
    let live = Live::new(&[]);
    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    remembered(&live, "gone");
    let chat = new(&live, &mut app, Harness::Claude, &dir(&live), true);
    assert_eq!(chosen(&mut app, index, chat), some("gone", "high"));
    listed(&mut app, chat);
    app.wait("the default", |app| {
        app.summary(index, chat)
            .is_some_and(|s| s.model.is_none() && s.effort.is_none())
    });
}

#[test]
fn each_profile_keeps_its_own_pick() {
    let tmp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(tmp.path()).unwrap();
    for id in ["work", "personal"] {
        fs::create_dir_all(base.join(format!(".claude-{id}"))).unwrap();
        fs::create_dir_all(base.join(id).join("p")).unwrap();
    }
    let b = base.display();
    let config = format!(
        "profiles:\n  \
         work:\n    roots: ['{b}/work']\n    claude_dir: '{b}/.claude-work'\n  \
         personal:\n    default: true\n    roots: ['{b}/personal']\n    \
         claude_dir: '{b}/.claude-personal'\n"
    );
    let live = Live::with_config(&[], &[], &config);
    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    let (work, personal) = (base.join("work/p"), base.join("personal/p"));
    for (cwd, pick) in [(&work, "sonnet"), (&personal, "haiku")] {
        let chat = new(&live, &mut app, Harness::Claude, cwd, true);
        listed(&mut app, chat);
        assert_eq!(chosen(&mut app, index, chat), NONE);
        model(&mut app, chat, pick, true);
    }
    for (cwd, pick) in [(&work, "sonnet"), (&personal, "haiku")] {
        let chat = new(&live, &mut app, Harness::Claude, cwd, true);
        assert_eq!(chosen(&mut app, index, chat).0.as_deref(), Some(pick));
    }
}
