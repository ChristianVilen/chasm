//! The messages chasm writes to `codex app-server`: JSON-RPC 2.0 without
//! its `"jsonrpc"` field, one object per line.
//!
//! chasm's requests carry string IDs; Codex's requests of chasm carry its
//! own, integers so far, which a reply repeats exactly. A prompt carries
//! the chasm action it is for as `clientUserMessageId`, which the mapper
//! reads back.

use chasm_model::{ActionId, AgentMode, GoalChange, TaskId};
use serde_json::{Value, json};

/// The ID suffixes of the handshake's requests besides the one opening
/// the thread.
pub const SKILLS: &str = "-skills";
pub const MODELS: &str = "-models";

/// `msg` as the line written for it.
pub fn line(msg: &Value) -> Vec<u8> {
    chasm_model::ndjson_line(msg)
}

/// The first message of a connection, naming chasm. `experimentalApi`
/// opens the requests chasm uses that Codex marks experimental
/// (`thread/settings/update`).
pub fn initialize(id: &str) -> Vec<u8> {
    line(&json!({
        "id": id,
        "method": "initialize",
        "params": {
            "clientInfo": {"name": "chasm", "title": "chasm", "version": env!("CARGO_PKG_VERSION")},
            "capabilities": {"experimentalApi": true},
        },
    }))
}

/// How a run opens its thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Open<'a> {
    /// A new thread.
    Start,
    /// The thread, as it was left.
    Resume(&'a str),
    /// A new thread with the conversation of `thread` up to `at`.
    Fork { thread: &'a str, at: ForkAt<'a> },
}

/// Where a fork of a thread ends, by Codex's turn IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForkAt<'a> {
    /// All of it.
    Whole,
    /// Through the turn, inclusive.
    Through(&'a str),
    /// Before the turn: none of it, nor any after.
    Before(&'a str),
}

pub const CONFIG: &str = "-config";

/// What follows Codex's answer to [`initialize`]: the acknowledgement,
/// chasm's skills (`skills`, a directory of skill directories), the
/// models a thread can switch to, and the configuration as seen from
/// `cwd`, whose instructions chasm adds to. Several lines, the requests'
/// IDs `id` with a suffix.
pub fn configure(id: &str, skills: Option<&str>, cwd: &str) -> Vec<u8> {
    let mut out = line(&json!({"method": "initialized"}));
    if let Some(root) = skills {
        out.extend(line(&json!({
            "id": format!("{id}{SKILLS}"),
            "method": "skills/extraRoots/set",
            "params": {"extraRoots": [root]},
        })));
    }
    out.extend(line(&json!({
        "id": format!("{id}{MODELS}"),
        "method": "model/list",
        "params": {},
    })));
    out.extend(line(&json!({
        "id": format!("{id}{CONFIG}"),
        "method": "config/read",
        "params": {"cwd": cwd},
    })));
    out
}

/// The instructions a thread opens with: the user's own, which a thread's
/// replace rather than join, then chasm's.
pub fn instructions(user: Option<&str>, hint: &str) -> String {
    match user.map(str::trim).filter(|u| !u.is_empty()) {
        Some(user) => format!("{user}\n\n{hint}"),
        None => hint.to_owned(),
    }
}

/// The request that opens the thread in `cwd` as `open` says under the
/// approvals mode the run launched with (`ask_approvals`), which a resumed
/// or forked thread would otherwise take from its rollout, with
/// `developer_instructions`. The thread's answer readies the run.
pub fn open(
    id: &str,
    cwd: &str,
    open: Open<'_>,
    ask_approvals: bool,
    developer_instructions: Option<&str>,
) -> Vec<u8> {
    let modes = crate::launch::modes(ask_approvals);
    let mut out = Vec::new();
    let mut params = json!({
        "cwd": cwd,
        "approvalPolicy": modes.policy,
        "sandbox": modes.launch_sandbox,
        // A session starts at Standard. Only its own confirmed choice
        // can ask for a different tier after the thread opens.
        "serviceTier": null,
        "developerInstructions": developer_instructions,
    });
    let method = match open {
        Open::Start => "thread/start",
        Open::Resume(thread) | Open::Fork { thread, .. } => {
            params["threadId"] = thread.into();
            // Without `excludeTurns`, Codex answers with the thread's whole
            // history, which chasm already has.
            params["excludeTurns"] = true.into();
            match open {
                Open::Fork { .. } => "thread/fork",
                _ => "thread/resume",
            }
        }
    };
    match open {
        Open::Fork {
            at: ForkAt::Through(turn),
            ..
        } => params["lastTurnId"] = turn.into(),
        Open::Fork {
            at: ForkAt::Before(turn),
            ..
        } => params["beforeTurnId"] = turn.into(),
        _ => {}
    }
    out.extend(line(&json!({"id": id, "method": method, "params": params})));
    out
}

/// Starts a new, empty thread in place of the run's, for chasm action
/// `action`, as Codex's `/clear` does: as `opened`, the request that
/// opened the run's thread, did, with its directory, approvals, sandbox
/// and instructions. `None` if `opened` opens no thread.
pub fn clear(action: ActionId, opened: &Value) -> Option<Value> {
    if !["thread/start", "thread/resume", "thread/fork"].contains(&opened["method"].as_str()?) {
        return None;
    }
    let mut params = opened["params"].as_object()?.clone();
    for key in ["threadId", "excludeTurns", "lastTurnId", "beforeTurnId"] {
        params.remove(key);
    }
    params.insert("sessionStartSource".into(), "clear".into());
    Some(json!({"id": format!("{CLEAR}{action}"), "method": "thread/start", "params": params}))
}

/// The chasm action a [`clear`] carries, if `msg` is one.
pub fn clear_action(msg: &Value) -> Option<ActionId> {
    if msg["method"] != "thread/start" {
        return None;
    }
    msg["id"].as_str()?.strip_prefix(CLEAR)?.parse().ok()
}

const CLEAR: &str = "clear:";

/// One part of a prompt's input: a text, or an image of `(media type,
/// base64 data)`. Codex takes a prompt's parts in order.
pub enum Input<'a> {
    Text(&'a str),
    Image(&'a str, &'a str),
}

/// A prompt's input of `parts`, in order.
pub fn input(parts: &[Input<'_>]) -> Vec<Value> {
    parts
        .iter()
        .map(|part| match part {
            Input::Text(text) => json!({"type": "text", "text": text}),
            Input::Image(mime, data) => {
                json!({"type": "image", "url": format!("data:{mime};base64,{data}")})
            }
        })
        .collect()
}

/// Starts a manual compaction. Its turn reports the outcome.
pub fn compact(id: &str, thread: &str) -> Value {
    json!({"id": id, "method": "thread/compact/start", "params": {"threadId": thread}})
}

/// A turn of `input` in thread `thread`, for chasm action `action`, in
/// the session's `mode`.
pub fn turn(id: &str, thread: &str, action: ActionId, input: Vec<Value>, mode: AgentMode) -> Value {
    let turn = crate::launch::turn(mode);
    json!({
        "id": id,
        "method": "turn/start",
        "params": {
            "approvalPolicy": turn.policy,
            "sandboxPolicy": {"type": turn.sandbox},
            "approvalsReviewer": turn.reviewer,
            "threadId": thread,
            "input": input,
            "clientUserMessageId": action.to_string(),
        },
    })
}

/// `input` joining turn `turn` of `thread`, for chasm action `action`.
/// Codex refuses it once `turn` isn't the one running.
pub fn steer(id: &str, thread: &str, turn: &str, action: ActionId, input: Vec<Value>) -> Value {
    json!({
        "id": id,
        "method": "turn/steer",
        "params": {
            "threadId": thread,
            "expectedTurnId": turn,
            "input": input,
            "clientUserMessageId": action.to_string(),
        },
    })
}

/// The chasm action a turn chasm wrote carries.
pub fn turn_action(msg: &Value) -> Option<ActionId> {
    msg["params"]["clientUserMessageId"].as_str()?.parse().ok()
}

/// Stops turn `turn` of `thread`. An empty `turn` stops the one starting,
/// which Codex hasn't named yet.
pub fn interrupt(id: &str, thread: &str, turn: &str) -> Value {
    json!({"id": id, "method": "turn/interrupt", "params": {"threadId": thread, "turnId": turn}})
}

/// Without a limit Codex returns the thread's entire process store.
pub fn list_terminals(id: &str, thread: &str) -> Value {
    json!({"id": id, "method": "thread/backgroundTerminals/list", "params": {"threadId": thread}})
}

/// Include the item so a later command reusing a process ID has a new task.
pub(crate) fn terminal_task(thread: &str, process: &str, item: &str) -> TaskId {
    TaskId(format!("terminal:{thread}:{process}:{item}"))
}

/// Recheck ownership before Stop. An exited command can still be draining
/// output after its process ID has been released for reuse.
pub fn check_terminal(id: &str, task: &TaskId) -> Option<Value> {
    let (thread, rest) = task.0.strip_prefix("terminal:")?.split_once(':')?;
    let (_, item) = rest.split_once(':')?;
    Some(list_terminals(&format!("check:{id}:{item}"), thread))
}

pub(crate) fn terminate_terminal(id: &str, task: &TaskId) -> Option<Value> {
    let (thread, rest) = task.0.strip_prefix("terminal:")?.split_once(':')?;
    let (process, item) = rest.split_once(':')?;
    Some(
        json!({"id": format!("{id}:{item}"), "method": "thread/backgroundTerminals/terminate",
        "params": {"threadId": thread, "processId": process}}),
    )
}

/// Switches `thread`'s model for its next turns.
pub fn set_model(id: &str, thread: &str, model: &str) -> Value {
    json!({"id": id, "method": "thread/settings/update", "params": {"threadId": thread, "model": model}})
}

/// An explicit null clears the tier. Omitting it leaves the thread unchanged.
pub fn set_speed(id: &str, thread: &str, tier: &str) -> Value {
    let tier = (tier != chasm_model::STANDARD).then_some(tier);
    json!({"id": id, "method": "thread/settings/update", "params": {"threadId": thread, "serviceTier": tier}})
}

/// Sets `thread`'s reasoning effort for its next turns.
pub fn set_effort(id: &str, thread: &str, effort: &str) -> Value {
    json!({"id": id, "method": "thread/settings/update", "params": {"threadId": thread, "effort": effort}})
}

const INITIAL_GOAL: &str = "goal:";

/// A goal dispatched from the queue owns the turn Codex starts for it.
pub fn initial_goal(
    action: ActionId,
    thread: &str,
    objective: &str,
    replacing: bool,
    mode: AgentMode,
) -> Vec<u8> {
    let id = format!("{INITIAL_GOAL}{action}");
    let mut out = Vec::new();
    // Non-bypass threads open read-only. A goal starts without turn/start,
    // so apply the selected workspace permissions on the thread first.
    if matches!(mode, AgentMode::AcceptEdits | AgentMode::Auto) {
        let turn = crate::launch::turn(mode);
        out.extend(line(&json!({
            "id": format!("{id}-mode"), "method": "thread/settings/update",
            "params": {"threadId": thread, "approvalPolicy": turn.policy,
                       "sandboxPolicy": {"type": turn.sandbox}, "approvalsReviewer": turn.reviewer}
        })));
    }
    let change = GoalChange::Set {
        objective: objective.into(),
    };
    out.extend(goal(&id, thread, &change, replacing).iter().flat_map(line));
    out
}

pub(crate) fn initial_goal_action(msg: &Value) -> Option<ActionId> {
    msg["id"].as_str()?.strip_prefix(INITIAL_GOAL)?.parse().ok()
}

/// Makes `change` to `thread`'s goal, as the user's own instruction. A new
/// objective `replacing` a goal clears that one first, as Codex's own
/// `/goal` does, so the new one starts with nothing spent: requests on one
/// thread are handled in order. Setting an active goal on an idle thread
/// starts a turn, and Codex starts the next one itself until the goal
/// stops.
pub fn goal(id: &str, thread: &str, change: &GoalChange, replacing: bool) -> Vec<Value> {
    let clear = |id: &str| {
        json!({"id": id, "method": "thread/goal/clear",
               "params": {"threadId": thread, "origin": "user"}})
    };
    let set = |objective: Option<&str>, status: &str| {
        let mut params = json!({"threadId": thread, "origin": "user", "status": status});
        if let Some(objective) = objective {
            params["objective"] = json!(objective);
        }
        json!({"id": id, "method": "thread/goal/set", "params": params})
    };
    match change {
        GoalChange::Set { objective } if replacing => {
            vec![
                clear(&format!("{id}-clear")),
                set(Some(objective), "active"),
            ]
        }
        GoalChange::Set { objective } => vec![set(Some(objective), "active")],
        GoalChange::Pause {} => vec![set(None, "paused")],
        GoalChange::Resume {} => vec![set(None, "active")],
        GoalChange::Clear {} => vec![clear(id)],
    }
}

/// Codex's request `id` as the text chasm keeps it by: its JSON.
pub fn provider_id(id: &Value) -> String {
    id.to_string()
}

/// The ID of Codex's request chasm keeps as `provider`.
pub fn request_id(provider: &str) -> Option<Value> {
    serde_json::from_str::<Value>(provider)
        .ok()
        .filter(|id| id.is_string() || id.is_number())
}

/// Answers Codex's approval request `id` with `decision`.
pub fn decide(id: &Value, decision: &str) -> Value {
    json!({"id": id, "result": {"decision": decision}})
}

/// The JSON-RPC code of a method the receiver doesn't serve.
pub const METHOD_NOT_FOUND: i64 = -32601;

/// Answers Codex's request `id` with an error.
pub fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({"id": id, "error": {"code": code, "message": message}})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_objective_replaces_the_goal_by_clearing_it_first() {
        let set = GoalChange::Set {
            objective: "ship it".into(),
        };
        let fresh = goal("g", "T", &set, false);
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0]["method"], "thread/goal/set");
        assert_eq!(
            fresh[0]["params"],
            json!({"threadId": "T", "origin": "user", "status": "active", "objective": "ship it"})
        );
        let replaced = goal("g", "T", &set, true);
        let methods: Vec<_> = replaced.iter().map(|m| m["method"].clone()).collect();
        assert_eq!(methods, ["thread/goal/clear", "thread/goal/set"]);
        assert_ne!(replaced[0]["id"], replaced[1]["id"]);
        let pause = goal("g", "T", &GoalChange::Pause {}, true);
        assert_eq!(pause[0]["params"]["status"], "paused");
        assert_eq!(pause[0]["params"].get("objective"), None);
    }

    #[test]
    fn a_turn_names_its_action_and_inlines_images() {
        let action: ActionId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        let msg = turn(
            "t",
            "T",
            action,
            input(&[Input::Text("hi"), Input::Image("image/png", "AAAA")]),
            AgentMode::Default,
        );
        assert_eq!(turn_action(&msg), Some(action));
        assert_eq!(
            msg["params"]["input"],
            json!([{"type": "text", "text": "hi"}, {"type": "image", "url": "data:image/png;base64,AAAA"}])
        );
    }

    #[test]
    fn a_turn_takes_its_mode_s_policy_sandbox_and_reviewer() {
        let action: ActionId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        for (mode, policy, sandbox, reviewer) in [
            (AgentMode::Default, "on-request", "readOnly", "user"),
            (
                AgentMode::AcceptEdits,
                "on-request",
                "workspaceWrite",
                "user",
            ),
            (
                AgentMode::Auto,
                "on-request",
                "workspaceWrite",
                "auto_review",
            ),
            (AgentMode::Bypass, "never", "dangerFullAccess", "user"),
        ] {
            let params = &turn("t", "T", action, Vec::new(), mode)["params"];
            assert_eq!(params["approvalPolicy"], policy, "{mode:?}");
            assert_eq!(params["sandboxPolicy"]["type"], sandbox, "{mode:?}");
            assert_eq!(params["approvalsReviewer"], reviewer, "{mode:?}");
            assert_eq!(crate::launch::turn_mode(params), Some(mode));
        }
        // A mode Codex lacks asks.
        let plan = &turn("t", "T", action, Vec::new(), AgentMode::Plan)["params"];
        assert_eq!(crate::launch::turn_mode(plan), Some(AgentMode::Default));
    }

    #[test]
    fn codex_s_request_ids_round_trip() {
        for id in [json!(0), json!(17), json!("abc")] {
            assert_eq!(request_id(&provider_id(&id)), Some(id));
        }
        assert_eq!(request_id("{}"), None);
        assert_eq!(request_id("nope"), None);
    }

    fn lines(bytes: Vec<u8>) -> Vec<Value> {
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.ends_with('\n'));
        text.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn the_handshake_gives_codex_chasm_s_skills_and_reads_its_configuration() {
        let configure = lines(configure("o", Some("/d/skills"), "/w"));
        let methods: Vec<_> = configure.iter().map(|m| m["method"].clone()).collect();
        assert_eq!(
            methods,
            [
                "initialized",
                "skills/extraRoots/set",
                "model/list",
                "config/read"
            ]
        );
        assert_eq!(configure[1]["params"]["extraRoots"], json!(["/d/skills"]));
        assert_eq!(configure[3]["params"], json!({"cwd": "/w"}));
        assert_eq!(lines(super::configure("o", None, "/w")).len(), 3);
    }

    #[test]
    fn the_handshake_starts_or_resumes_the_thread() {
        let start = lines(open("o", "/w", Open::Start, true, Some("hint")));
        assert_eq!(start.len(), 1);
        assert_eq!(start[0]["method"], "thread/start");
        assert_eq!(start[0]["id"], "o");
        assert_eq!(start[0]["params"]["developerInstructions"], "hint");
        // Without instructions of chasm's, the thread keeps the user's.
        let bare = lines(open("o", "/w", Open::Start, true, None));
        assert!(bare[0]["params"]["developerInstructions"].is_null());
        let resume = lines(open("o", "/w", Open::Resume("T"), false, Some("hint")));
        assert_eq!(
            resume[0]["params"],
            json!({
                "threadId": "T",
                "cwd": "/w",
                "excludeTurns": true,
                "approvalPolicy": "never",
                "sandbox": "danger-full-access",
                "serviceTier": null,
                "developerInstructions": "hint",
            })
        );
        let fork = |at| {
            lines(open(
                "o",
                "/w",
                Open::Fork { thread: "T", at },
                false,
                Some("hint"),
            ))
        };
        let whole = fork(ForkAt::Whole);
        assert_eq!(whole[0]["method"], "thread/fork");
        assert_eq!(whole[0]["params"], resume[0]["params"]);
        let through = fork(ForkAt::Through("U"));
        assert_eq!(through[0]["params"]["lastTurnId"], "U");
        assert!(through[0]["params"].get("beforeTurnId").is_none());
        let before = fork(ForkAt::Before("U"));
        assert_eq!(before[0]["params"]["beforeTurnId"], "U");
        assert!(before[0]["params"].get("lastTurnId").is_none());
    }

    #[test]
    fn a_clear_starts_a_thread_as_the_run_s_own_opened() {
        let action: ActionId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        let resume = lines(open("o", "/w", Open::Resume("T"), true, Some("hint")));
        let clear = clear(action, &resume[0]).unwrap();
        assert_eq!(clear["method"], "thread/start");
        assert_eq!(
            clear["params"],
            json!({
                "cwd": "/w",
                "approvalPolicy": "on-request",
                "sandbox": "read-only",
                "serviceTier": null,
                "developerInstructions": "hint",
                "sessionStartSource": "clear",
            })
        );
        assert_eq!(clear_action(&clear), Some(action));
        let fork = lines(open(
            "o",
            "/w",
            Open::Fork {
                thread: "T",
                at: ForkAt::Before("U"),
            },
            true,
            None,
        ));
        let from_fork = super::clear(action, &fork[0]).unwrap();
        assert!(from_fork["params"].get("beforeTurnId").is_none());
        assert!(from_fork["params"].get("threadId").is_none());
        let start = lines(open("o", "/w", Open::Start, true, Some("hint")));
        assert_eq!(start[0]["id"], "o");
        assert_eq!(clear_action(&start[0]), None);
        assert_eq!(super::clear(action, &json!({"method": "turn/start"})), None);
    }

    #[test]
    fn a_thread_s_instructions_replace_the_user_s_so_they_carry_them() {
        assert_eq!(instructions(None, "hint"), "hint");
        assert_eq!(instructions(Some("  "), "hint"), "hint");
        assert_eq!(
            instructions(Some("Be brief.\n"), "hint"),
            "Be brief.\n\nhint"
        );
    }
}
