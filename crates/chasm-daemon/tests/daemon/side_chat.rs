//! Side chats: sessions beside their parent that continue its
//! conversation, started, closed, reopened, deleted and archived with it,
//! against a real chasmd whose agents are fake-claude, fake-codex, fake-pi
//! and fake-agy processes.

use crate::support;

use std::fs;
use std::path::{Path, PathBuf};

use chasm_client::{TopicHandle, View};
use chasm_daemon::ctl::{Request as Ctl, Response};
use chasm_model::{Harness, Item, ItemBody, Notice, PaneId, SessionId, TurnState};
use chasm_protocol::layout::{
    Axis, Binding, LayoutAction as L, LayoutTarget, Node, Placed, WorktreeLayout,
};
use chasm_protocol::{ActResult, Action, Created, Disposition, Rejection, SendMode, Topic};
use chasm_run::session_dir::{self, IN_LOG, InRecord};
use serde_json::Value;
use support::app::App;
use support::live::{HISTORY_TICK, Live, now_ns};
use support::wait_until;

/// The parent's Claude session.
const SID: &str = "3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915";
/// The Claude sessions side chats fork into.
const FORKS: [&str; 3] = [
    "5b0e2d1c-0000-4000-8000-0000000000a1",
    "5b0e2d1c-0000-4000-8000-0000000000a2",
    "5b0e2d1c-0000-4000-8000-0000000000a3",
];

fn u(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}

fn user_line(uuid: &str, text: &str) -> String {
    format!(
        r#"{{"type":"user","session_id":"","parent_tool_use_id":null,"uuid":"{uuid}","message":{{"role":"user","content":"{text}"}}}}"#
    )
}

fn replay(sid: &str, uuid: &str, text: &str) -> String {
    format!(
        r#"{{"type":"user","message":{{"role":"user","content":"{text}"}},"session_id":"{sid}","parent_tool_use_id":null,"uuid":"{uuid}","isReplay":true}}"#
    )
}

fn assistant(sid: &str, id: &str, text: &str) -> String {
    format!(
        r#"{{"type":"assistant","message":{{"model":"m","id":"{id}","type":"message","role":"assistant","content":[{{"type":"text","text":"{text}"}}]}},"parent_tool_use_id":null,"session_id":"{sid}","uuid":"{id}-u"}}"#
    )
}

fn result(sid: &str) -> String {
    format!(
        r#"{{"type":"result","subtype":"success","is_error":false,"result":"ok","stop_reason":"end_turn","num_turns":1,"session_id":"{sid}"}}"#
    )
}

fn system_init(sid: &str) -> String {
    format!(
        r#"{{"type":"system","subtype":"init","cwd":"/tmp","session_id":"{sid}","tools":[],"model":"m","permissionMode":"default","uuid":"init-u"}}"#
    )
}

/// Appends a transcript entry of Claude session `sid`, as Claude keeps it.
fn kept(sid: &str, entry: &str) -> String {
    format!("### append $FAKE_CLAUDE_DIR/projects/-p/{sid}.jsonl {entry}\n")
}

/// A transcript user entry, which history indexes.
fn kept_user(sid: &str, uuid: &str, parent: &str, text: &str) -> String {
    kept(
        sid,
        &format!(
            r#"{{"type":"user","sessionId":"{sid}","cwd":"/p","timestamp":"2026-01-01T00:00:00Z","uuid":"{uuid}","parentUuid":{parent},"message":{{"role":"user","content":"{text}"}}}}"#
        ),
    )
}

/// The parent's run: turn "first" answers "one", then turn "second" runs
/// until `go` exists, then answers "two" and waits for more.
fn parent_script(go: &Path) -> String {
    let mut s = format!(">>> {}\n", user_line(&u(1), "first"));
    s += &format!("{}\n{}\n", system_init(SID), replay(SID, &u(1), "first"));
    s += &kept_user(SID, &u(1), "null", "first");
    s += &kept(
        SID,
        &format!(
            r#"{{"type":"assistant","sessionId":"{SID}","timestamp":"2026-01-01T00:00:01Z","uuid":"msg_1-u","parentUuid":"{}"}}"#,
            u(1)
        ),
    );
    s += &format!("{}\n{}\n", assistant(SID, "msg_1", "one"), result(SID));
    s += &format!(">>> {}\n", user_line(&u(2), "second"));
    s += &format!("{}\n", replay(SID, &u(2), "second"));
    s += &format!("### await {}\n", go.display());
    s += &format!("{}\n{}\n", assistant(SID, "msg_2", "two"), result(SID));
    s += "### hang\n";
    s
}

/// A side chat's run in Claude session `native`: `args` checked, its
/// first prompt, whatever it is, answered "sure", and a transcript of its
/// own with `word` in it. With `go`, the turn waits for it to exist.
fn side_script(native: &str, args: Option<&str>, word: &str, go: Option<&Path>) -> String {
    let mut s = String::new();
    if let Some(args) = args {
        s += &format!("### args {args}\n");
    }
    s += &format!("### prompt {}\n", u(9));
    s += &format!("{}\n{}\n", system_init(native), replay(native, &u(9), "q"));
    s += &kept_user(native, &u(9), "null", word);
    if let Some(go) = go {
        s += &format!("### await {}\n", go.display());
    }
    s += &format!(
        "{}\n{}\n",
        assistant(native, "msg_s", "sure"),
        result(native)
    );
    s += "### hang\n";
    s
}

/// A new git repository, registered as a project, so that its sessions
/// have panes.
fn project(live: &Live) -> PathBuf {
    let root = fs::canonicalize(live.env.home.path())
        .unwrap()
        .join(format!("proj-{}", now_ns()));
    fs::create_dir(&root).unwrap();
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .current_dir(&root)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@t",
        "commit",
        "-q",
        "--allow-empty",
        "-m",
        "init",
    ]);
    match live.ctl(Ctl::ProjectAdd {
        path: root.clone(),
        name: None,
    }) {
        Response::ProjectAdded { .. } => root,
        other => panic!("{other:?}"),
    }
}

/// A new session of `harness` in `cwd`.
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

fn send(session: SessionId, text: &str) -> Action {
    Action::Send {
        attachments: Vec::new(),
        session,
        text: text.into(),
        mode: SendMode::Queue,
        consumes_draft_rev: None,
        from: None,
        no_report: false,
    }
}

fn done(result: ActResult) {
    assert!(matches!(result, ActResult::Done { .. }), "{result:?}");
}

/// Starts a side chat of `parent` asking `question`: the side chat and
/// its pane.
fn start(live: &Live, app: &mut App, parent: SessionId, question: &str) -> (SessionId, PaneId) {
    match app.act(Action::StartSideChat {
        session: parent,
        question: Some(question.into()),
    }) {
        ActResult::Done {
            created:
                Some(Created::Placed {
                    pane,
                    resource: Placed::Agent { session },
                    ..
                }),
            ..
        } => (session, pane),
        other => panic!("{other:?}\n{}", live.log()),
    }
}

/// Opens a side chat of `parent` that waits for its first prompt.
fn open(live: &Live, app: &mut App, parent: SessionId) -> SessionId {
    match app.act(Action::StartSideChat {
        session: parent,
        question: None,
    }) {
        ActResult::Done {
            created:
                Some(Created::Placed {
                    resource: Placed::Agent { session },
                    ..
                }),
            ..
        } => session,
        other => panic!("{other:?}\n{}", live.log()),
    }
}

/// Closes the pane showing `session`.
fn close_pane(app: &mut App, ws: TopicHandle, session: SessionId) {
    app.wait("its pane", |app| layout_of(app, ws, session).is_some());
    let layout = layout_of(app, ws, session).unwrap();
    let (window, pane) = layout.find(&Binding::Agent { session }).unwrap();
    done(app.act(Action::Layout(L::ClosePane {
        target: LayoutTarget {
            worktree: layout.worktree.clone(),
            base_rev: Some(layout.rev),
        },
        window,
        pane,
    })));
    app.wait("the pane to close", |app| {
        layout_of(app, ws, session).is_none()
    });
}

fn draft(session: SessionId, text: &str) -> Action {
    Action::SetDraft {
        session,
        text: text.into(),
        attachments: Vec::new(),
        base_rev: chasm_protocol::DraftRev(0),
    }
}

fn workspace(app: &mut App) -> TopicHandle {
    let handle = app.subscribe(Topic::Workspace {});
    app.wait("the workspace", |app| {
        app.store
            .get(handle)
            .is_some_and(|t| t.is_current() && !matches!(t.view, View::Empty))
    });
    handle
}

/// The layout that shows, or showed, `session`.
fn layout_of(app: &App, handle: TopicHandle, session: SessionId) -> Option<WorktreeLayout> {
    let binding = Binding::Agent { session };
    match &app.store.get(handle).unwrap().view {
        View::Workspace(w) => w
            .layouts
            .values()
            .find(|l| l.find(&binding).is_some())
            .cloned(),
        other => panic!("{other:?}"),
    }
}

/// The window showing `session`, its tree drawn with the names in
/// `names`: `[a | b]` left and right, `[a / b]` top and bottom; and
/// whether its pane is the selected one of the active window.
fn drawn(
    app: &App,
    handle: TopicHandle,
    session: SessionId,
    names: &[(SessionId, &str)],
) -> (String, bool) {
    fn draw(node: &Node, names: &[(SessionId, &str)]) -> String {
        match node {
            Node::Leaf {
                binding: Binding::Agent { session },
                ..
            } => names
                .iter()
                .find(|(s, _)| s == session)
                .map_or("?".to_owned(), |(_, n)| (*n).to_owned()),
            Node::Leaf { .. } => "terminal".to_owned(),
            Node::Split {
                axis,
                first,
                second,
                ..
            } => {
                let sep = match axis {
                    Axis::LeftRight => "|",
                    Axis::TopBottom => "/",
                };
                format!("[{} {sep} {}]", draw(first, names), draw(second, names))
            }
        }
    }
    let layout = layout_of(app, handle, session).expect("a pane showing it");
    let (window, pane) = layout.find(&Binding::Agent { session }).unwrap();
    let w = layout.window(window).unwrap();
    let selected = layout.active == Some(window) && w.selected == pane;
    (draw(&w.root, names), selected)
}

/// The JSON chasm wrote to `session`'s run `run`, in order.
fn written(live: &Live, session: &str, run: &str) -> Vec<Value> {
    let log = live.dir(session, run).join(IN_LOG);
    session_dir::scan_log::<InRecord>(&log)
        .unwrap()
        .records
        .into_iter()
        .filter_map(|r| match r {
            InRecord::Accepted { payload, .. } => Some(payload),
            _ => None,
        })
        .flat_map(|payload| {
            payload
                .split(|b| *b == b'\n')
                .filter(|l| !l.is_empty())
                .map(|l| serde_json::from_slice::<Value>(l).unwrap())
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The text blocks of the first prompt chasm wrote to `session`'s first
/// Claude run.
fn claude_prompt(live: &Live, session: &str) -> Vec<String> {
    claude_prompt_of(live, session, "1")
}

/// The user texts of `items`.
fn user_texts(items: &[(u64, Item)]) -> Vec<String> {
    items
        .iter()
        .filter_map(|(_, i)| match &i.body {
            ItemBody::UserMessage { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// The arguments of the `n`-th fake-claude started, from 0.
fn claude_args(live: &Live, n: usize) -> String {
    let record: Value =
        serde_json::from_slice(&fs::read(live.fake.path().join(format!("record-{n}"))).unwrap())
            .unwrap();
    record["args"].to_string()
}

fn wait_turn(live: &Live, session: &str, n: u32) {
    wait_until(&format!("turn {n} of {session} to end"), || {
        let state = live.live_state(session);
        state.turn == TurnState::Idle {} && state.last_turn.is_some_and(|t| t.n >= n)
    });
}

fn running(live: &Live, session: &str) -> bool {
    matches!(live.live_state(session).turn, TurnState::Running { .. })
}

fn count(live: &Live, table: &str, session: SessionId) -> i64 {
    live.env
        .db()
        .query_row(
            &format!("SELECT count(*) FROM {table} WHERE session_id = ?1"),
            [session.to_string()],
            |r| r.get(0),
        )
        .unwrap()
}

fn exists(live: &Live, session: SessionId) -> bool {
    count(live, "sessions", session) == 1
}

fn disposition(app: &App, index: TopicHandle, session: SessionId) -> Option<Disposition> {
    app.summary(index, session).and_then(|s| s.disposition)
}

/// A side chat started while its parent runs a turn leaves that turn
/// alone: it is placed right of the parent's pane and selected, labelled
/// a side chat, and its question, queued as its first prompt, runs in a
/// fork of the parent's Claude session at the parent's last finished
/// reply. What the parent did since reaches the agent only, ahead of the
/// question; its timeline shows the question under the side chat's
/// notice. It takes no checkpoint.
#[test]
fn a_side_chat_starts_beside_its_running_parent_and_forks_its_last_reply() {
    let dir = tempfile::tempdir().unwrap();
    let go = dir.path().join("go");
    let args = format!("--resume {SID} --fork-session --resume-session-at msg_1-u");
    let side = side_script(FORKS[0], Some(&args), "zebra", None);
    let live = Live::new(&[&parent_script(&go), &side]);
    let mut app = App::new(&live);
    let ws = workspace(&mut app);
    let cwd = project(&live);
    let index = app.subscribe(Topic::Index {});
    let parent = new_session(&live, &mut app, Harness::Claude, &cwd);
    let parent_id = parent.to_string();
    done(app.act(send(parent, "first")));
    wait_turn(&live, &parent_id, 1);
    done(app.act(send(parent, "second")));
    wait_until("the parent's second turn to run", || {
        running(&live, &parent_id)
    });
    let parent_run = live.live_state(&parent_id).run.clone();

    let (side, pane) = start(&live, &mut app, parent, "why?");
    let side_id = side.to_string();
    let names = [(parent, "P"), (side, "S")];
    app.wait("the side chat's pane", |app| {
        layout_of(app, ws, side).is_some()
    });
    assert_eq!(drawn(&app, ws, side, &names), ("[P | S]".to_owned(), true));
    assert_eq!(
        layout_of(&app, ws, side)
            .unwrap()
            .find(&Binding::Agent { session: side })
            .unwrap()
            .1,
        pane
    );
    // Its turn runs, the parent's still does, in the same run.
    wait_turn(&live, &side_id, 1);
    assert!(running(&live, &parent_id));
    assert_eq!(live.live_state(&parent_id).run, parent_run);
    app.wait("its row", |app| app.summary(index, side).is_some());
    let row = app.summary(index, side).unwrap();
    assert_eq!(row.role.side_chat_of(), Some(parent));
    // Its title is claimed: none is generated for it.
    let claimed: bool = live
        .env
        .db()
        .query_row(
            "SELECT title_claimed FROM sessions WHERE session_id = ?1",
            [&side_id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(claimed);

    // The agent got the framing and the parent's turn since, then the
    // question; the timeline shows the question.
    let blocks = claude_prompt(&live, &side_id);
    let [carried, question] = &blocks[..] else {
        panic!("{blocks:?}");
    };
    assert!(carried.starts_with("You are in a side chat"), "{carried}");
    assert!(carried.ends_with("- User: second"), "{carried}");
    assert!(!carried.contains("- User: first"), "{carried}");
    assert_eq!(question, "why?");
    let shown = live.timeline(&side_id);
    assert_eq!(user_texts(&shown), ["why?"]);
    assert!(matches!(
        shown.first().map(|(_, i)| &i.body),
        Some(ItemBody::Notice {
            notice: Notice::SideChat { from, mid_turn: true, no_reply: false, .. }
        }) if *from == parent
    ));
    assert_eq!(count(&live, "turn_checkpoints", side), 0);
    assert!(count(&live, "turn_checkpoints", parent) > 0);

    // A busy parent still can't be archived, its side chat left as it is.
    assert!(matches!(
        app.act(Action::Archive {
            session: parent,
            force: false
        }),
        ActResult::Rejected {
            reason: Rejection::Busy { .. }
        }
    ));
    assert_eq!(app.summary(index, side).unwrap().disposition, None);

    // Nor does a side chat of a side chat start, leaving nothing behind.
    let sessions = || -> i64 {
        live.env
            .db()
            .query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))
            .unwrap()
    };
    let dirs = || {
        fs::read_dir(live.env.paths.data_dir.join("sessions"))
            .unwrap()
            .count()
    };
    let before = (sessions(), dirs());
    assert_eq!(
        app.act(Action::StartSideChat {
            session: side,
            question: Some("and?".into()),
        }),
        ActResult::Rejected {
            reason: Rejection::Unsupported {}
        }
    );
    assert_eq!((sessions(), dirs()), before);
    fs::write(&go, "").unwrap();
    wait_turn(&live, &parent_id, 2);
}

/// A side chat opened without a question runs nothing. Its first prompt,
/// sent once the parent has finished the turn that ran as it opened, forks
/// the parent at the reply of that turn, and carries nothing of it again.
#[test]
fn a_waiting_side_chat_starts_from_its_parent_as_its_first_prompt_is_sent() {
    let dir = tempfile::tempdir().unwrap();
    let go = dir.path().join("go");
    let args = format!("--resume {SID} --fork-session --resume-session-at msg_2-u");
    let parent_run = parent_script(&go).replace(
        "### hang\n",
        &(kept(
            SID,
            &format!(
                r#"{{"type":"assistant","sessionId":"{SID}","timestamp":"2026-01-01T00:00:02Z","uuid":"msg_2-u","parentUuid":"{}"}}"#,
                u(1)
            ),
        ) + "### hang\n"),
    );
    let side = side_script(FORKS[0], Some(&args), "zebra", None);
    let live = Live::new(&[&parent_run, &side]);
    let mut app = App::new(&live);
    let ws = workspace(&mut app);
    let cwd = project(&live);
    let index = app.subscribe(Topic::Index {});
    let parent = new_session(&live, &mut app, Harness::Claude, &cwd);
    let parent_id = parent.to_string();
    done(app.act(send(parent, "first")));
    wait_turn(&live, &parent_id, 1);
    done(app.act(send(parent, "second")));
    wait_until("the parent's second turn to run", || {
        running(&live, &parent_id)
    });

    let side = open(&live, &mut app, parent);
    let side_id = side.to_string();
    let names = [(parent, "P"), (side, "S")];
    app.wait("the side chat's pane", |app| {
        layout_of(app, ws, side).is_some()
    });
    assert_eq!(drawn(&app, ws, side, &names), ("[P | S]".to_owned(), true));
    app.wait("its row", |app| app.summary(index, side).is_some());
    assert_eq!(
        app.summary(index, side).unwrap().role.side_chat_of(),
        Some(parent)
    );
    let mid_turn = |live: &Live| match live.timeline(&side_id).first().map(|(_, i)| &i.body) {
        Some(ItemBody::Notice {
            notice: Notice::SideChat { mid_turn, .. },
        }) => *mid_turn,
        other => panic!("{other:?}"),
    };
    assert!(mid_turn(&live));

    // Asked for again, the one waiting is shown, and no other is made.
    assert_eq!(open(&live, &mut app, parent), side);
    let dirs = fs::read_dir(live.env.paths.data_dir.join("sessions"))
        .unwrap()
        .count();
    assert_eq!(dirs, 2);

    fs::write(&go, "").unwrap();
    wait_turn(&live, &parent_id, 2);
    assert_eq!(count(&live, "prompts", side), 0);
    assert!(
        !live.fake.path().join("record-1").exists(),
        "no agent before the first prompt"
    );

    done(app.act(send(side, "why?")));
    wait_turn(&live, &side_id, 1);
    let blocks = claude_prompt(&live, &side_id);
    let [carried, question] = &blocks[..] else {
        panic!("{blocks:?}");
    };
    assert!(carried.starts_with("You are in a side chat"), "{carried}");
    assert!(!carried.contains("second"), "{carried}");
    assert_eq!(question, "why?");
    assert!(!mid_turn(&live), "its notice says how the parent was then");
    assert_eq!(user_texts(&live.timeline(&side_id)), ["why?"]);

    // Used, it no longer stands in for a new one.
    assert_ne!(open(&live, &mut app, parent), side);
}

/// The digest a waiting side chat's first prompt carries is of the turn
/// running as it is sent, not as the side chat opened.
#[test]
fn a_waiting_side_chats_digest_is_made_with_its_first_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let go = dir.path().join("go");
    let args = format!("--resume {SID} --fork-session --resume-session-at msg_1-u");
    let side = side_script(FORKS[0], Some(&args), "zebra", None);
    let live = Live::new(&[&parent_script(&go), &side]);
    let mut app = App::new(&live);
    let cwd = project(&live);
    let parent = new_session(&live, &mut app, Harness::Claude, &cwd);
    let parent_id = parent.to_string();
    done(app.act(send(parent, "first")));
    wait_turn(&live, &parent_id, 1);
    let side = open(&live, &mut app, parent);
    done(app.act(send(parent, "second")));
    wait_until("the parent's second turn to run", || {
        running(&live, &parent_id)
    });
    done(app.act(send(side, "why?")));
    wait_turn(&live, &side.to_string(), 1);
    let blocks = claude_prompt(&live, &side.to_string());
    assert!(blocks[0].ends_with("- User: second"), "{blocks:?}");
    fs::write(&go, "").unwrap();
    wait_turn(&live, &parent_id, 2);
}

/// A side chat that waits for its first prompt goes with its pane, unless
/// it has a draft: then it is kept to reopen, until its parent is archived.
#[test]
fn a_waiting_side_chat_leaves_nothing_but_a_draft() {
    let live = Live::new(&[]);
    let mut app = App::new(&live);
    let ws = workspace(&mut app);
    let index = app.subscribe(Topic::Index {});
    let cwd = project(&live);
    let parent = new_session(&live, &mut app, Harness::Claude, &cwd);
    let blank = open(&live, &mut app, parent);
    app.wait("its row", |app| app.summary(index, blank).is_some());
    close_pane(&mut app, ws, blank);
    assert!(!exists(&live, blank));
    assert_eq!(count(&live, "session_forks", blank), 0);
    app.wait("its row to go", |app| app.summary(index, blank).is_none());
    let dir = live.env.paths.data_dir.join("sessions");
    assert!(!dir.join(blank.to_string()).exists());

    let drafted = open(&live, &mut app, parent);
    done(app.act(draft(drafted, "half a thought")));
    // Shown, it is still the one to ask in.
    assert_eq!(open(&live, &mut app, parent), drafted);
    close_pane(&mut app, ws, drafted);
    assert!(exists(&live, drafted));
    // Closed, it isn't: another opens, and it can be shown again.
    let second = open(&live, &mut app, parent);
    assert_ne!(second, drafted);
    done(app.act(Action::ReopenSideChat { session: drafted }));

    // Archived with the parent, the draft's is kept and the blank one goes.
    done(app.act(Action::Archive {
        session: parent,
        force: false,
    }));
    assert!(exists(&live, drafted));
    assert!(!exists(&live, second));
}

/// A blank agent whose side chat was never used either goes with it when
/// it is archived.
#[test]
fn a_blank_agent_with_a_waiting_side_chat_is_discarded_with_it() {
    let live = Live::new(&[]);
    let mut app = App::new(&live);
    let cwd = project(&live);
    let parent = new_session(&live, &mut app, Harness::Claude, &cwd);
    crate::support::wait_until("the parent", || exists(&live, parent));
    live.env
        .db()
        .execute("UPDATE sessions SET discardable = 1", [])
        .unwrap();
    let side = open(&live, &mut app, parent);
    done(app.act(Action::Archive {
        session: parent,
        force: false,
    }));
    assert!(!exists(&live, side));
    assert!(!exists(&live, parent));
}

/// The text blocks of the first prompt chasm wrote to run `run` of
/// Claude session `session`.
fn claude_prompt_of(live: &Live, session: &str, run: &str) -> Vec<String> {
    let prompt = written(live, session, run)
        .into_iter()
        .find(|w| w["type"] == "user")
        .expect("a prompt");
    match &prompt["message"]["content"] {
        Value::String(text) => vec![text.clone()],
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b["text"].as_str().map(str::to_owned))
            .collect(),
        other => panic!("{other}"),
    }
}

/// A side chat of a parent whose Claude session was compacted since its
/// last finished reply doesn't fork there, as Claude can't resume at an
/// entry before its newest compaction: it starts afresh, carried the
/// conversation through that reply and what the parent did since.
#[test]
fn a_side_chat_of_a_compacted_parent_starts_afresh_with_the_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let go = dir.path().join("go");
    let boundary = format!(
        r#"{{"type":"system","subtype":"compact_boundary","sessionId":"{SID}","uuid":"b-u","parentUuid":null,"logicalParentUuid":"msg_1-u"}}"#
    );
    let parent = parent_script(&go).replacen(
        "### await",
        &format!("{}### await", kept(SID, &boundary)),
        1,
    );
    let side = side_script(FORKS[0], None, "zebra", None);
    let live = Live::new(&[&parent, &side]);
    let mut app = App::new(&live);
    let cwd = project(&live);
    let parent = new_session(&live, &mut app, Harness::Claude, &cwd);
    let parent_id = parent.to_string();
    done(app.act(send(parent, "first")));
    wait_turn(&live, &parent_id, 1);
    done(app.act(send(parent, "second")));
    let transcript = live.fake.path().join(format!("projects/-p/{SID}.jsonl"));
    wait_until("the parent's transcript to be compacted", || {
        running(&live, &parent_id)
            && fs::read_to_string(&transcript).is_ok_and(|t| t.contains("compact_boundary"))
    });

    let (side, _) = start(&live, &mut app, parent, "why?");
    let side_id = side.to_string();
    wait_turn(&live, &side_id, 1);
    let args = claude_args(&live, 1);
    assert!(!args.contains("--resume"), "{args}");
    let blocks = claude_prompt(&live, &side_id);
    let [carried, question] = &blocks[..] else {
        panic!("{blocks:?}");
    };
    assert!(carried.contains("first"), "{carried}");
    assert!(carried.contains("one"), "{carried}");
    assert!(carried.contains("You are in a side chat"), "{carried}");
    assert!(carried.ends_with("- User: second"), "{carried}");
    assert_eq!(question, "why?");
    assert!(running(&live, &parent_id));
    fs::write(&go, "").unwrap();
    wait_turn(&live, &parent_id, 2);
}

/// A side chat whose fork of its parent's Claude session fails as its
/// first run starts, before its question reached the agent, is resumed
/// once, afresh, for that question, which carries the framing and the
/// parent's activity since: the question isn't left waiting on an agent
/// that is gone.
#[test]
fn a_side_chat_whose_fork_fails_retries_afresh() {
    // Every run is asked for bypassPermissions before its first prompt,
    // which the failing fork never answers.
    const MODE: &str = r#"{"type":"control_request","request_id":"mode","request":{"subtype":"set_permission_mode","mode":"bypassPermissions"}}"#;
    const MODE_SET: &str = r#"{"type":"control_response","response":{"subtype":"success","request_id":"mode","response":{"mode":"bypassPermissions"}}}"#;
    let moded = |script: String| format!(">>> {MODE}\n{MODE_SET}\n{script}");
    let dir = tempfile::tempdir().unwrap();
    let go = dir.path().join("go");
    let failing = format!(
        "### args --resume {SID} --fork-session --resume-session-at msg_1-u\n\
         {{\"type\":\"system\",\"subtype\":\"hook_started\",\"hook_id\":\"h\",\"hook_name\":\"SessionStart:fork\",\"hook_event\":\"SessionStart\",\"uuid\":\"h-u\",\"session_id\":\"{}\"}}\n\
         ### stderr No message found with message.uuid of: msg_1-u\n\
         ### exit 1\n",
        FORKS[0]
    );
    let parent = moded(parent_script(&go));
    let side = moded(side_script(FORKS[1], None, "zebra", None));
    let live = Live::with_config(
        &[&parent, &failing, &side],
        &[],
        "agents:\n  default_mode:\n    claude: bypassPermissions\n",
    );
    let mut app = App::new(&live);
    let cwd = project(&live);
    let parent = new_session(&live, &mut app, Harness::Claude, &cwd);
    let parent_id = parent.to_string();
    done(app.act(send(parent, "first")));
    wait_turn(&live, &parent_id, 1);
    done(app.act(send(parent, "second")));
    wait_until("the parent's second turn to run", || {
        running(&live, &parent_id)
    });

    let (side, _) = start(&live, &mut app, parent, "why?");
    let side_id = side.to_string();
    wait_turn(&live, &side_id, 1);
    let args = claude_args(&live, 2);
    assert!(!args.contains("--resume"), "{args}");
    let blocks = claude_prompt_of(&live, &side_id, "2");
    let [carried, question] = &blocks[..] else {
        panic!("{blocks:?}");
    };
    assert!(carried.starts_with("You are in a side chat"), "{carried}");
    assert!(carried.ends_with("- User: second"), "{carried}");
    assert_eq!(question, "why?");
    assert_eq!(user_texts(&live.timeline(&side_id)), ["why?"]);
    fs::write(&go, "").unwrap();
    wait_turn(&live, &parent_id, 2);
}

/// Later side chats stack below the newest one open beside the parent,
/// each selected; with no finished reply of the parent's, one starts
/// afresh with the framing alone.
#[test]
fn later_side_chats_stack_below_and_none_forks_without_a_reply() {
    let scripts: Vec<String> = FORKS
        .iter()
        .map(|native| side_script(native, None, "zebra", None))
        .collect();
    let scripts: Vec<&str> = scripts.iter().map(String::as_str).collect();
    let live = Live::new(&scripts);
    let mut app = App::new(&live);
    let ws = workspace(&mut app);
    let cwd = project(&live);
    let parent = new_session(&live, &mut app, Harness::Claude, &cwd);
    let (a, _) = start(&live, &mut app, parent, "one?");
    let (b, _) = start(&live, &mut app, parent, "two?");
    let (c, _) = start(&live, &mut app, parent, "three?");
    let names = [(parent, "P"), (a, "A"), (b, "B"), (c, "C")];
    app.wait("the third pane", |app| layout_of(app, ws, c).is_some());
    assert_eq!(
        drawn(&app, ws, c, &names),
        ("[P | [A / [B / C]]]".to_owned(), true)
    );
    for side in [a, b, c] {
        let id = side.to_string();
        wait_turn(&live, &id, 1);
        let shown = live.timeline(&id);
        assert!(matches!(
            shown.first().map(|(_, i)| &i.body),
            Some(ItemBody::Notice {
                notice: Notice::SideChat {
                    mid_turn: false,
                    no_reply: true,
                    ..
                }
            })
        ));
        let blocks = claude_prompt(&live, &id);
        assert!(
            blocks[0].starts_with("You are in a side chat"),
            "{blocks:?}"
        );
        assert!(!blocks[0].contains("activity"), "{blocks:?}");
    }
    for n in 0..3 {
        let args = claude_args(&live, n);
        assert!(!args.contains("--resume"), "{args}");
    }
}

/// Closing a side chat's pane keeps it once it was used, and deletes one
/// never sent anything; one kept is shown again by `ReopenSideChat`, which
/// sends nothing, and opens a tab of its own when no pane shows the
/// parent.
#[test]
fn a_closed_side_chat_is_kept_once_used_and_reopened_without_sending() {
    let live = Live::new(&[&side_script(FORKS[0], None, "zebra", None)]);
    let mut app = App::new(&live);
    let ws = workspace(&mut app);
    let cwd = project(&live);
    let parent = new_session(&live, &mut app, Harness::Claude, &cwd);
    let (used, _) = start(&live, &mut app, parent, "why?");
    let used_id = used.to_string();
    wait_turn(&live, &used_id, 1);
    app.wait("the pane", |app| layout_of(app, ws, used).is_some());
    let close = |app: &mut App, session: SessionId| {
        let layout = layout_of(app, ws, session).unwrap();
        let (window, pane) = layout.find(&Binding::Agent { session }).unwrap();
        done(app.act(Action::Layout(L::ClosePane {
            target: LayoutTarget {
                worktree: layout.worktree.clone(),
                base_rev: Some(layout.rev),
            },
            window,
            pane,
        })));
        app.wait("the pane to close", |app| {
            layout_of(app, ws, session).is_none()
        });
    };
    close(&mut app, used);
    assert!(exists(&live, used));

    // One never sent anything goes: as one is whose question was taken
    // back before it ran.
    let unused = new_session(&live, &mut app, Harness::Claude, &cwd);
    live.env
        .db()
        .execute(
            "UPDATE sessions SET side_chat_of = ?1 WHERE session_id = ?2",
            [parent.to_string(), unused.to_string()],
        )
        .unwrap();
    done(app.act(Action::ReopenSideChat { session: unused }));
    app.wait("its pane", |app| layout_of(app, ws, unused).is_some());
    close(&mut app, unused);
    assert!(!exists(&live, unused));

    // Reopened, it splits the parent's pane again and runs nothing.
    let prompts = count(&live, "prompts", used);
    let names = [(parent, "P"), (used, "S")];
    done(app.act(Action::ReopenSideChat { session: used }));
    app.wait("the pane back", |app| layout_of(app, ws, used).is_some());
    assert_eq!(drawn(&app, ws, used, &names), ("[P | S]".to_owned(), true));
    // Again selects it where it is.
    done(app.act(Action::ReopenSideChat { session: used }));
    assert_eq!(count(&live, "prompts", used), prompts);
    assert_eq!(live.live_state(&used_id).last_turn.map(|t| t.n), Some(1));

    // With no pane showing the parent, it opens in a tab of its own.
    close(&mut app, used);
    close(&mut app, parent);
    done(app.act(Action::ReopenSideChat { session: used }));
    app.wait("the pane back", |app| layout_of(app, ws, used).is_some());
    assert_eq!(drawn(&app, ws, used, &names), ("S".to_owned(), true));
    assert!(exists(&live, parent));

    // Only side chats reopen.
    assert_eq!(
        app.act(Action::ReopenSideChat { session: parent }),
        ActResult::Rejected {
            reason: Rejection::Unsupported {}
        }
    );
}

/// The thread the Codex parent's scripts open, the turn its first runs,
/// and the thread a fork of it opens.
const THREAD: &str = "01a24df0-4e49-7532-a01e-c4730af5d480";
const TURN: &str = "01a24df0-75af-79f2-9dac-73839d6d4b54";
const CHILD_THREAD: &str = "01a24f00-0000-7000-8000-0000000000c1";

/// A Codex side chat forks the parent's thread through the turn of its
/// last reply.
#[test]
fn a_codex_side_chat_forks_the_parents_thread_at_its_last_reply() {
    let scripts = chasm_fake::codex::scripts("resume").unwrap();
    let forked = scripts[1]
        .replace(THREAD, CHILD_THREAD)
        .replace(r#""method": "thread/resume""#, r#""method": "thread/fork""#);
    let live = Live::codex(&[scripts[0].clone(), forked]);
    let rollout = live
        .codex_home()
        .join("sessions/2026/12/07")
        .join(format!("rollout-2026-12-07T02-40-00-{THREAD}.jsonl"));
    fs::create_dir_all(rollout.parent().unwrap()).unwrap();
    fs::write(&rollout, "{}\n").unwrap();
    let mut app = App::new(&live);
    let cwd = project(&live);
    let parent = new_session(&live, &mut app, Harness::Codex, &cwd);
    let parent_id = parent.to_string();
    done(app.act(send(parent, "Reply with one word: pong.")));
    wait_turn(&live, &parent_id, 1);
    let (side, _) = start(
        &live,
        &mut app,
        parent,
        "What one word did you reply in your last turn?",
    );
    let side_id = side.to_string();
    wait_turn(&live, &side_id, 1);
    let writes = written(&live, &side_id, "1");
    let methods: Vec<&str> = writes.iter().filter_map(|w| w["method"].as_str()).collect();
    assert_eq!(methods[5], "thread/fork", "{methods:?}");
    assert_eq!(writes[5]["params"]["threadId"], THREAD);
    assert_eq!(writes[5]["params"]["lastTurnId"], TURN);
    assert_eq!(writes[6]["params"]["threadId"], CHILD_THREAD);
    let input = writes[6]["params"]["input"].to_string();
    assert!(input.contains("You are in a side chat"), "{input}");
    assert_eq!(
        live.live_state(&side_id).provider_session.as_deref(),
        Some(CHILD_THREAD)
    );
}

/// The Pi session the parent's scripts open, and the one a side chat's
/// own scripts open.
const PI_SESSION: &str = "01a24d60-0000-7000-8000-000000000001";
const PI_CHILD: &str = "01a24d60-0000-7000-8000-0000000000c1";

/// A Pi side chat's run, in a Pi session of its own.
fn pi_side() -> String {
    chasm_fake::pi::scripts("resume").unwrap()[0].replace(PI_SESSION, PI_CHILD)
}

/// The prompts chasm wrote to `session`'s first Pi run.
fn pi_prompts(live: &Live, session: &str) -> Vec<String> {
    written(live, session, "1")
        .iter()
        .filter(|w| w["type"] == "prompt")
        .map(|w| w["message"].as_str().unwrap().to_owned())
        .collect()
}

fn pi_args(live: &Live, n: usize) -> Vec<String> {
    live.pi_record(n)["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap().to_owned())
        .collect()
}

/// A Pi side chat starts a Pi session of its own, whether or not its parent
/// is running, carried the conversation through the parent's last reply and
/// what the parent did since.
#[test]
fn a_pi_side_chat_starts_afresh_with_the_conversation_carried() {
    let parent_run = chasm_fake::pi::scripts("resume").unwrap().remove(0);
    // A second turn that starts and never ends.
    let second = [
        r#"{"dir": "in", "msg": {"id": "p2", "type": "prompt", "message": "Count to ten."}}"#,
        r#"{"dir": "out", "msg": {"id": "p2", "type": "response", "command": "prompt", "success": true, "data": {"disposition": "started"}}}"#,
        r#"{"dir": "out", "msg": {"type": "agent_start"}}"#,
        r#"{"dir": "out", "msg": {"type": "turn_start"}}"#,
        r#"{"dir": "out", "msg": {"type": "message_start", "message": {"role": "user", "content": [{"type": "text", "text": "Count to ten."}]}}}"#,
        r#"{"dir": "out", "msg": {"type": "message_end", "message": {"role": "user", "content": [{"type": "text", "text": "Count to ten."}]}}}"#,
    ]
    .join("\n");
    let live = Live::pi(&[format!("{parent_run}{second}\n"), pi_side()]);
    let file = live
        .pi_agent_dir()
        .join("sessions/--w--")
        .join(format!("2026-12-07T00-00-00-000Z_{PI_SESSION}.jsonl"));
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(
        &file,
        format!("{{\"type\":\"session\",\"id\":\"{PI_SESSION}\"}}\n"),
    )
    .unwrap();
    let mut app = App::new(&live);
    let cwd = project(&live);
    let parent = new_session(&live, &mut app, Harness::Pi, &cwd);
    let parent_id = parent.to_string();
    done(app.act(send(parent, "Remember the word teal.")));
    wait_turn(&live, &parent_id, 1);
    done(app.act(send(parent, "Count to ten.")));
    wait_until("the parent's second turn to run", || {
        running(&live, &parent_id)
    });

    let (side, _) = start(&live, &mut app, parent, "why?");
    let side_id = side.to_string();
    wait_turn(&live, &side_id, 1);
    let args = pi_args(&live, 1);
    assert!(
        !args
            .iter()
            .any(|a| a == "--fork" || a.starts_with("--session")),
        "{args:?}"
    );
    let prompts = pi_prompts(&live, &side_id);
    let [prompt] = &prompts[..] else {
        panic!("{prompts:?}");
    };
    assert!(prompt.contains("Remember the word teal."), "{prompt}");
    assert!(prompt.contains("First."), "{prompt}");
    assert!(prompt.contains("- User: Count to ten."), "{prompt}");
    assert!(prompt.ends_with("\n\nwhy?"), "{prompt}");
    assert!(running(&live, &parent_id));
}

/// The agy session the parent's scripts open, and the one a side chat's
/// own scripts open.
const AGY_SESSION: &str = "26a1623a-030f-44e1-8f96-32de87640c5b";
const AGY_CHILD: &str = "26a1623a-0000-4000-8000-0000000000c1";

/// An agy parent's first run: a turn that remembers PELICAN, then, with
/// `hang`, a second turn that starts and never ends.
fn agy_parent(hang: bool) -> String {
    let mut s = chasm_fake::agy::scripts("resume").unwrap().remove(0);
    if hang {
        let update = serde_json::json!({"dir": "out", "msg": {"jsonrpc": "2.0",
            "method": "session/update", "params": {"sessionId": AGY_SESSION, "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "Counting: one, two"}}}}});
        let prompt = serde_json::json!({"dir": "in", "msg": {"jsonrpc": "2.0", "id": 4,
            "method": "session/prompt", "params": {"sessionId": AGY_SESSION, "prompt": []}}});
        s += &format!("{prompt}\n{update}\n");
    }
    s
}

/// An agy side chat's run: it opens its session with `open`, as agy
/// answers `session/resume` and `session/fork` alike, and has one turn in
/// a session of its own.
fn agy_side(open: &str) -> String {
    let mut lines: Vec<String> = chasm_fake::agy::scripts("resume").unwrap()[1]
        .lines()
        .map(|l| l.replace(AGY_SESSION, AGY_CHILD))
        .collect();
    let opened = lines
        .iter()
        .position(|l| l.contains(r#""method": "session/resume""#))
        .unwrap();
    lines[opened] = match open {
        "session/fork" => lines[opened]
            .replace("session/resume", open)
            .replace(AGY_CHILD, AGY_SESSION),
        "session/new" => serde_json::json!({"dir": "in", "msg": {"jsonrpc": "2.0", "id": 2,
            "method": "session/new", "params": {"cwd": "/", "mcpServers": []}}})
        .to_string(),
        other => panic!("{other}"),
    };
    lines.join("\n") + "\n"
}

/// An agy side chat of an idle parent forks the parent's whole session,
/// which holds the conversation up to its last reply and nothing after.
/// One of a running parent can't: that fork would hold the turn so far,
/// so it opens a new session, carried the conversation and the turn's
/// digest, as Pi's does.
#[test]
fn an_agy_side_chat_forks_an_idle_parent_and_carries_a_running_ones() {
    for hang in [false, true] {
        let open = match hang {
            false => "session/fork",
            true => "session/new",
        };
        let live = Live::agy(&[agy_parent(hang), agy_side(open)]);
        let mut app = App::new(&live);
        let cwd = project(&live);
        let parent = new_session(&live, &mut app, Harness::Agy, &cwd);
        let parent_id = parent.to_string();
        done(app.act(send(parent, "Remember the code word PELICAN.")));
        wait_turn(&live, &parent_id, 1);
        if hang {
            done(app.act(send(parent, "Count to ten.")));
            wait_until("the parent's second turn to run", || {
                running(&live, &parent_id)
            });
        }

        let (side, _) = start(&live, &mut app, parent, "What was the code word?");
        let side_id = side.to_string();
        wait_turn(&live, &side_id, 1);
        let writes = written(&live, &side_id, "1");
        let opened = writes
            .iter()
            .find(|w| {
                w["method"]
                    .as_str()
                    .is_some_and(|m| m.starts_with("session/"))
            })
            .unwrap();
        assert_eq!(opened["method"], open, "{writes:?}");
        assert_eq!(
            opened["params"]["_meta"]["antigravity"]["systemPrompt"]["append"],
            chasm_daemon::skill::HINT,
            "{opened}"
        );
        let prompt = writes
            .iter()
            .find(|w| w["method"] == "session/prompt")
            .unwrap()["params"]["prompt"]
            .to_string();
        assert!(prompt.contains("You are in a side chat"), "{prompt}");
        assert!(prompt.contains("What was the code word?"), "{prompt}");
        match hang {
            false => {
                assert_eq!(opened["params"]["sessionId"], AGY_SESSION);
                assert!(!prompt.contains("PELICAN"), "the fork has it: {prompt}");
            }
            true => {
                assert!(
                    prompt.contains("Remember the code word PELICAN."),
                    "{prompt}"
                );
                assert!(prompt.contains("- User: Count to ten."), "{prompt}");
                assert!(running(&live, &parent_id));
            }
        }
        assert_eq!(
            live.live_state(&side_id).provider_session.as_deref(),
            Some(AGY_CHILD)
        );
    }
}

/// The hits of a history search, once the index has read everything
/// written before `marker`, a word only a transcript written last has.
fn search_after(app: &mut App, query: &str, marker: &str) -> Vec<chasm_protocol::HistoryHit> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let search =
        |app: &mut App, query: &str| match app.fetch(chasm_protocol::FetchReq::SearchHistory {
            query: query.into(),
            limit: 10,
            profile: None,
        }) {
            Ok(chasm_protocol::FetchBody::SearchHistory { hits, .. }) => hits,
            Err(chasm_protocol::FetchError::Internal { message }) if message == "disconnected" => {
                Vec::new()
            }
            other => panic!("{other:?}"),
        };
    while search(app, marker).is_empty() {
        assert!(std::time::Instant::now() < deadline, "{marker} indexed");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    search(app, query)
}

/// Deleting a side chat, idle or running, stops it, removes its pane,
/// rows and directory, and moves its own Claude transcript to the Trash,
/// never its parent's: history doesn't find it once its rows are gone.
#[test]
fn a_deleted_side_chat_is_gone_with_its_own_transcript_only() {
    let trash = tempfile::tempdir().unwrap();
    let dir: &'static str = Box::leak(trash.path().to_str().unwrap().to_owned().into_boxed_str());
    let go = trash.path().join("never");
    let parent_go = trash.path().join("parent-never");
    let live = Live::with_vars(
        &[
            &parent_script(&parent_go),
            &side_script(FORKS[0], None, "zebra", None),
            &side_script(FORKS[1], None, "zebra", Some(&go)),
        ],
        &[("CHASM_TEST_TRASH", dir), HISTORY_TICK],
    );
    let mut app = App::new(&live);
    let ws = workspace(&mut app);
    let cwd = project(&live);
    let parent = new_session(&live, &mut app, Harness::Claude, &cwd);
    let parent_id = parent.to_string();
    done(app.act(send(parent, "first")));
    wait_turn(&live, &parent_id, 1);
    let (idle, _) = start(&live, &mut app, parent, "why?");
    wait_turn(&live, &idle.to_string(), 1);
    let (busy, _) = start(&live, &mut app, parent, "and?");
    let busy_id = busy.to_string();
    wait_until("the busy side chat's turn to run", || {
        running(&live, &busy_id)
    });
    let projects = live.fake.path().join("projects/-p");
    for native in [SID, FORKS[0], FORKS[1]] {
        assert!(
            projects.join(format!("{native}.jsonl")).exists(),
            "{native}"
        );
    }

    for (side, native) in [(idle, FORKS[0]), (busy, FORKS[1])] {
        let result = app.act(Action::DeleteSideChat { session: side });
        assert!(
            matches!(result, ActResult::Done { .. }),
            "{result:?}\n{}",
            live.log()
        );
        assert!(!exists(&live, side));
        for table in ["prompts", "runs", "session_forks", "dispositions", "drafts"] {
            assert_eq!(count(&live, table, side), 0, "{table}");
        }
        assert!(
            !live
                .env
                .paths
                .data_dir
                .join("sessions")
                .join(side.to_string())
                .exists()
        );
        assert!(!projects.join(format!("{native}.jsonl")).exists());
        assert!(trash.path().join(format!("{native}.jsonl")).exists());
        app.wait("its pane to go", |app| layout_of(app, ws, side).is_none());
    }
    assert!(projects.join(format!("{SID}.jsonl")).exists());
    assert!(exists(&live, parent));
    // Not a session, nor one that isn't a side chat.
    assert_eq!(
        app.act(Action::DeleteSideChat { session: idle }),
        ActResult::Rejected {
            reason: Rejection::NotFound {}
        }
    );
    assert_eq!(
        app.act(Action::DeleteSideChat { session: parent }),
        ActResult::Rejected {
            reason: Rejection::Unsupported {}
        }
    );

    // History, synced since, doesn't bring them back.
    fs::write(
        projects.join("00000000-0000-4000-8000-0000000000ff.jsonl"),
        r#"{"type":"user","sessionId":"00000000-0000-4000-8000-0000000000ff","cwd":"/p","timestamp":"2026-01-01T00:00:00Z","message":{"role":"user","content":"marmot"}}"#
            .to_owned()
            + "\n",
    )
    .unwrap();
    assert_eq!(search_after(&mut app, "zebra", "marmot"), []);
}

/// Deleting a side chat ends its watches and stops a check of one running
/// now, rather than letting it spend until its deadline.
#[test]
fn deleting_a_side_chat_stops_its_watch_check_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let script = |name: &str, body: String| {
        use std::os::unix::fs::PermissionsExt as _;
        let path = d.join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path.to_str().unwrap().to_owned()
    };
    let feed = script("feed", r#"echo '{"results":[{"id":"a"}]}'"#.to_owned());
    // The checking model records its PID and waits, as a slow call would.
    let pid = d.join("judge.pid");
    let judge = script(
        "judge",
        format!(
            "echo $$ > '{}'; while :; do sleep 0.05; done",
            pid.display()
        ),
    );
    let judge: &'static str = Box::leak(judge.into_boxed_str());
    let live = Live::with_vars(
        &[
            &parent_script(&d.join("never")),
            &side_script(FORKS[0], None, "zebra", None),
        ],
        &[("CHASM_WATCH_BIN", judge)],
    );
    let mut app = App::new(&live);
    let cwd = project(&live);
    let parent = new_session(&live, &mut app, Harness::Claude, &cwd);
    done(app.act(send(parent, "first")));
    wait_turn(&live, &parent.to_string(), 1);
    let (side, _) = start(&live, &mut app, parent, "why?");
    wait_turn(&live, &side.to_string(), 1);

    let proposal = chasm_protocol::WatchProposal {
        title: "Crash".into(),
        brief: "Only crashes on startup.".into(),
        matches: "Issues that report a crash".into(),
        trigger: chasm_protocol::WatchTrigger::New {},
        lifetime: chasm_protocol::WatchLifetime::Ongoing {},
        repeat: chasm_protocol::Repeat::Every { every_ms: 900_000 },
        sources: vec![chasm_protocol::WatchSource {
            source: "issues".into(),
            argv: vec![feed],
            output: Default::default(),
            records: "/results".into(),
            key: chasm_protocol::WatchKeyRule::Pointer {
                pointer: "/id".into(),
            },
            link: None,
            fields: vec![],
            coverage: "newest 30".into(),
        }],
        model: Some(chasm_protocol::WatchModel {
            harness: Harness::Claude,
            model: "haiku".into(),
        }),
        ignore: vec![],
        seeds: vec![],
        seeds_complete: false,
        max_runs: None,
        expires_in_ms: None,
        limits: chasm_protocol::WatchLimits::default(),
        caveats: vec![],
    };
    match app.act(Action::AddWatch {
        session: side,
        proposal: Box::new(proposal),
        replaces: None,
        from: None,
    }) {
        ActResult::Done {
            created: Some(Created::Watch { .. }),
            ..
        } => {}
        other => panic!("{other:?}\n{}", live.log()),
    }
    wait_until("the check's model call", || {
        fs::read_to_string(&pid).is_ok_and(|p| p.trim().parse::<i32>().is_ok())
    });
    let judge_pid: i32 = fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
    assert!(support::alive(judge_pid));

    done(app.act(Action::DeleteSideChat { session: side }));
    // At once, not at the clock's next look or the check's deadline.
    let started = std::time::Instant::now();
    wait_until("the check to stop", || !support::alive(judge_pid));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}

/// A start that can't go ahead is turned away before it allocates
/// anything: a blank question, and a parent in no worktree to place a
/// pane in.
#[test]
fn a_blank_question_or_a_loose_parent_starts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let live = Live::new(&[&parent_script(&dir.path().join("never"))]);
    let mut app = App::new(&live);
    let cwd = project(&live);
    let placed = new_session(&live, &mut app, Harness::Claude, &cwd);
    let loose_dir = tempfile::tempdir().unwrap();
    let loose = new_session(&live, &mut app, Harness::Claude, loose_dir.path());
    let sessions = || -> i64 {
        live.env
            .db()
            .query_row("SELECT count(*) FROM sessions", [], |r| r.get(0))
            .unwrap()
    };
    let dirs = || {
        fs::read_dir(live.env.paths.data_dir.join("sessions"))
            .unwrap()
            .count()
    };
    let before = (sessions(), dirs());
    for question in ["", "  \n\t "] {
        let result = app.act(Action::StartSideChat {
            session: placed,
            question: Some(question.into()),
        });
        assert!(
            matches!(
                result,
                ActResult::Rejected {
                    reason: Rejection::CannotFork { .. }
                }
            ),
            "{result:?}"
        );
    }
    assert_eq!(
        app.act(Action::StartSideChat {
            session: loose,
            question: Some("why?".into()),
        }),
        ActResult::Rejected {
            reason: Rejection::NotPlaceable {}
        }
    );
    assert_eq!((sessions(), dirs()), before);
}

/// Deleting an archived parent from History deletes its side chats with it,
/// their own transcripts to the Trash.
#[test]
fn deleting_an_archived_parent_from_history_deletes_its_side_chats() {
    let dir = tempfile::tempdir().unwrap();
    let trash = tempfile::tempdir().unwrap();
    let trash_dir: &'static str =
        Box::leak(trash.path().to_str().unwrap().to_owned().into_boxed_str());
    // Both say what they used.
    let using = |script: String, sid: &str| {
        let used = r#""usage":{"input_tokens":40,"output_tokens":2}"#;
        let total = r#""modelUsage":{"m":{"inputTokens":40,"outputTokens":2,"costUSD":0.5}}"#;
        let result = result(sid);
        let told = result.replacen('{', &format!("{{{used},{total},\"total_cost_usd\":0.5,"), 1);
        script.replacen(&result, &told, 1)
    };
    let parent_run = using(parent_script(&dir.path().join("never")), SID);
    let side_run = using(side_script(FORKS[0], None, "zebra", None), FORKS[0]);
    let live = Live::with_vars(
        &[&parent_run, &side_run],
        &[("CHASM_TEST_TRASH", trash_dir), HISTORY_TICK],
    );
    let mut app = App::new(&live);
    let index = app.subscribe(Topic::Index {});
    let cwd = project(&live);
    let parent = new_session(&live, &mut app, Harness::Claude, &cwd);
    let parent_id = parent.to_string();
    done(app.act(send(parent, "first")));
    wait_turn(&live, &parent_id, 1);
    let (side, _) = start(&live, &mut app, parent, "why?");
    wait_turn(&live, &side.to_string(), 1);
    done(app.act(Action::Archive {
        session: parent,
        force: false,
    }));
    for s in [parent, side] {
        wait_until("archived and stopped", || {
            matches!(
                live.live_state(&s.to_string()).run,
                chasm_model::RunState::Ended { .. }
            )
        });
    }
    app.wait("both archived", |app| {
        [parent, side].iter().all(|s| {
            matches!(
                disposition(app, index, *s),
                Some(Disposition::Archived { .. })
            )
        })
    });
    // Old enough that nothing may still be writing to them.
    let projects = live.fake.path().join("projects/-p");
    let an_hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    for native in [SID, FORKS[0]] {
        fs::File::open(projects.join(format!("{native}.jsonl")))
            .unwrap()
            .set_modified(an_hour_ago)
            .unwrap();
        // The parent and side chat can be indexed in separate passes.
        // Deletion finds the side chat's transcript through the index.
        wait_until(&format!("{native} indexed"), || {
            matches!(
                app.fetch(chasm_protocol::FetchReq::HistorySession {
                    harness: Harness::Claude,
                    native_id: native.into(),
                }),
                Ok(chasm_protocol::FetchBody::HistorySession { .. })
            )
        });
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let deletion = loop {
        let asked = app.fetch(chasm_protocol::FetchReq::HistoryDeletion {
            harness: Harness::Claude,
            native_id: SID.into(),
        });
        match asked {
            Ok(chasm_protocol::FetchBody::HistoryDeletion { deletion })
                if deletion.refused.is_none() =>
            {
                break deletion;
            }
            other => assert!(
                std::time::Instant::now() < deadline,
                "{other:?}\n{}",
                live.log()
            ),
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    assert_eq!(deletion.archived, 1);
    done(app.act(Action::DeleteHistory {
        harness: Harness::Claude,
        native_id: SID.into(),
        paths: deletion.paths.clone(),
        archived: deletion.archived,
    }));
    assert!(!exists(&live, parent));
    assert!(!exists(&live, side), "{}", live.log());
    assert!(trash.path().join(format!("{SID}.jsonl")).exists());
    assert!(trash.path().join(format!("{}.jsonl", FORKS[0])).exists());
    assert!(!projects.join(format!("{}.jsonl", FORKS[0])).exists());

    // What both used still counts, once, without what they were called.
    let query = chasm_protocol::UsageQuery {
        profile: None,
        harness: None,
        range: chasm_protocol::UsageRange::All {},
        midnights: Vec::new(),
        bars: Vec::new(),
    };
    let report = match app.fetch(chasm_protocol::FetchReq::Usage { query }) {
        Ok(chasm_protocol::FetchBody::Usage { report }) => report,
        other => panic!("{other:?}\n{}", live.log()),
    };
    let sessions: Vec<_> = report.chats.iter().filter_map(|c| c.session).collect();
    assert!(sessions.contains(&parent) && sessions.contains(&side));
    assert_eq!(report.chats.len(), 2, "{report:?}");
    for chat in &report.chats {
        assert!(chat.deleted && chat.gone && chat.title.is_empty() && !chat.cwd.is_empty());
    }
    let used: Vec<_> = (report.uses.iter())
        .map(|u| (u.input, u.output, u.cost_usd))
        .collect();
    assert_eq!(used, [(40, 2, Some(0.5)); 2]);
}

/// Archiving a parent archives its side chats with it, a busy one stopped,
/// their panes gone; undoing that archive, or restoring the parent, brings
/// them back. None takes an archive, snooze or rename of its own.
#[test]
fn archiving_a_parent_archives_its_side_chats_and_undo_brings_them_back() {
    let dir = tempfile::tempdir().unwrap();
    let never = dir.path().join("never");
    let live = Live::new(&[
        &parent_script(&dir.path().join("parent-never")),
        &side_script(FORKS[0], None, "zebra", None),
        &side_script(FORKS[1], None, "zebra", Some(&never)),
        &side_script(FORKS[2], None, "zebra", None),
    ]);
    let mut app = App::new(&live);
    let ws = workspace(&mut app);
    let index = app.subscribe(Topic::Index {});
    let cwd = project(&live);
    let parent = new_session(&live, &mut app, Harness::Claude, &cwd);
    let parent_id = parent.to_string();
    done(app.act(send(parent, "first")));
    wait_turn(&live, &parent_id, 1);
    let (idle, _) = start(&live, &mut app, parent, "why?");
    wait_turn(&live, &idle.to_string(), 1);
    let (busy, _) = start(&live, &mut app, parent, "and?");
    let busy_id = busy.to_string();
    wait_until("the busy side chat's turn to run", || {
        running(&live, &busy_id)
    });
    // Archived, set aside or renamed only with its parent, never on its own.
    for action in [
        Action::Archive {
            session: idle,
            force: false,
        },
        Action::Snooze {
            session: idle,
            until: chasm_protocol::SnoozeUntil::UntilNeeded {},
        },
        Action::RenameSession {
            session: idle,
            title: "named".into(),
        },
    ] {
        assert_eq!(
            app.act(action),
            ActResult::Rejected {
                reason: Rejection::Unsupported {}
            }
        );
    }
    app.wait("the side chats' rows", |app| {
        [parent, idle, busy]
            .iter()
            .all(|s| app.summary(index, *s).is_some())
    });
    let archived = |app: &App, s: SessionId| {
        matches!(
            disposition(app, index, s),
            Some(Disposition::Archived { .. })
        )
    };

    let archive = chasm_client::new_action_id();
    done(app.act_as(
        archive,
        Action::Archive {
            session: parent,
            force: false,
        },
    ));
    app.wait("the parent and its side chats archived", |app| {
        [parent, idle, busy].iter().all(|s| archived(app, *s))
    });
    for s in [parent, idle, busy] {
        assert!(layout_of(&app, ws, s).is_none(), "{s}");
    }
    wait_until("the busy side chat to stop", || {
        matches!(
            live.live_state(&busy_id).run,
            chasm_model::RunState::Ended { .. }
        )
    });

    let undo = || Action::UndoArchive {
        session: parent,
        archive,
    };
    let mut undone = app.act(undo());
    while undone
        == (ActResult::Rejected {
            reason: Rejection::StopPending {},
        })
    {
        std::thread::sleep(std::time::Duration::from_millis(50));
        undone = app.act(undo());
    }
    done(undone);
    app.wait("the set archived with it back", |app| {
        [parent, idle, busy].iter().all(|s| !archived(app, *s))
    });

    // Restoring the parent does the same.
    done(app.act(Action::Archive {
        session: parent,
        force: false,
    }));
    app.wait("archived again", |app| {
        [parent, idle, busy].iter().all(|s| archived(app, *s))
    });
    done(app.act(Action::Restore { session: parent }));
    app.wait("restored with it", |app| {
        [parent, idle, busy].iter().all(|s| !archived(app, *s))
    });
}
