//! The messages chasm writes to `codex app-server`: JSON-RPC 2.0 without
//! its `"jsonrpc"` field, one object per line.
//!
//! chasm's requests carry string IDs; Codex's requests of chasm carry its
//! own, integers so far, which a reply repeats exactly. A prompt carries
//! the chasm action it is for as `clientUserMessageId`, which the mapper
//! reads back.

use chasm_model::ActionId;
use serde_json::{Value, json};

/// The ID suffixes of the handshake's requests besides the one opening
/// the thread.
pub const SKILLS: &str = "-skills";
pub const MODELS: &str = "-models";

/// `msg` as the line written for it.
pub fn line(msg: &Value) -> Vec<u8> {
    let mut line = msg.to_string().into_bytes();
    line.push(b'\n');
    line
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

/// What follows Codex's answer to [`initialize`]: the acknowledgement,
/// chasm's skills (`skills`, a directory of skill directories), the
/// models a thread can switch to, then the thread, opened in `cwd` as
/// `open` says under the approvals mode the run launched with
/// (`ask_approvals`), which a resumed or forked thread would otherwise
/// take from its rollout. The thread's answer readies the run. Several
/// lines, the requests' IDs `id` and `id` with a suffix.
pub fn open(
    id: &str,
    skills: Option<&str>,
    cwd: &str,
    open: Open<'_>,
    ask_approvals: bool,
) -> Vec<u8> {
    let (policy, sandbox) = crate::launch::modes(ask_approvals);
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
    let mut params = json!({"cwd": cwd, "approvalPolicy": policy, "sandbox": sandbox});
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

/// A prompt's input: `texts`, then `images` (`(media type, base64
/// data)`).
pub fn input(texts: &[&str], images: &[(&str, &str)]) -> Vec<Value> {
    let mut input: Vec<Value> = texts
        .iter()
        .map(|text| json!({"type": "text", "text": text}))
        .collect();
    input.extend(
        images.iter().map(
            |(mime, data)| json!({"type": "image", "url": format!("data:{mime};base64,{data}")}),
        ),
    );
    input
}

/// A turn of `input` in thread `thread`, for chasm action `action`.
pub fn turn(id: &str, thread: &str, action: ActionId, input: Vec<Value>) -> Value {
    json!({
        "id": id,
        "method": "turn/start",
        "params": {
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

/// Switches `thread`'s model for its next turns.
pub fn set_model(id: &str, thread: &str, model: &str) -> Value {
    json!({"id": id, "method": "thread/settings/update", "params": {"threadId": thread, "model": model}})
}

/// Sets `thread`'s reasoning effort for its next turns.
pub fn set_effort(id: &str, thread: &str, effort: &str) -> Value {
    json!({"id": id, "method": "thread/settings/update", "params": {"threadId": thread, "effort": effort}})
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
    fn a_turn_names_its_action_and_inlines_images() {
        let action: ActionId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        let msg = turn("t", "T", action, input(&["hi"], &[("image/png", "AAAA")]));
        assert_eq!(turn_action(&msg), Some(action));
        assert_eq!(
            msg["params"]["input"],
            json!([{"type": "text", "text": "hi"}, {"type": "image", "url": "data:image/png;base64,AAAA"}])
        );
    }

    #[test]
    fn codex_s_request_ids_round_trip() {
        for id in [json!(0), json!(17), json!("abc")] {
            assert_eq!(request_id(&provider_id(&id)), Some(id));
        }
        assert_eq!(request_id("{}"), None);
        assert_eq!(request_id("nope"), None);
    }

    #[test]
    fn the_handshake_starts_or_resumes_the_thread() {
        let lines = |bytes: Vec<u8>| -> Vec<Value> {
            let text = String::from_utf8(bytes).unwrap();
            assert!(text.ends_with('\n'));
            text.lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect()
        };
        let start = lines(open("o", Some("/d/skills"), "/w", Open::Start, true));
        let methods: Vec<_> = start.iter().map(|m| m["method"].clone()).collect();
        assert_eq!(
            methods,
            [
                "initialized",
                "skills/extraRoots/set",
                "model/list",
                "thread/start"
            ]
        );
        assert_eq!(start[1]["params"]["extraRoots"], json!(["/d/skills"]));
        assert_eq!(start[3]["id"], "o");
        let resume = lines(open("o", None, "/w", Open::Resume("T"), false));
        assert_eq!(resume.len(), 3);
        assert_eq!(
            resume[2]["params"],
            json!({
                "threadId": "T",
                "cwd": "/w",
                "excludeTurns": true,
                "approvalPolicy": "never",
                "sandbox": "danger-full-access",
            })
        );
        let fork = |at| lines(open("o", None, "/w", Open::Fork { thread: "T", at }, false));
        let whole = fork(ForkAt::Whole);
        assert_eq!(whole[2]["method"], "thread/fork");
        assert_eq!(whole[2]["params"], resume[2]["params"]);
        let through = fork(ForkAt::Through("U"));
        assert_eq!(through[2]["params"]["lastTurnId"], "U");
        assert!(through[2]["params"].get("beforeTurnId").is_none());
        let before = fork(ForkAt::Before("U"));
        assert_eq!(before[2]["params"]["beforeTurnId"], "U");
        assert!(before[2]["params"].get("lastTurnId").is_none());
    }
}
