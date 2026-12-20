//! JSON-RPC 2.0 messages as ACP sends them, one per line, and the frames
//! chasm writes to an agent.
//!
//! Only the envelope is typed. Payloads stay [`Value`]s, so fields an agent
//! adds survive into [`Raw`](chasm_model::CanonicalEvent::Raw) and
//! [`Unsupported`](chasm_model::Request::Unsupported) as it sent them.

use chasm_model::ActionId;
use serde_json::{Map, Value, json};

/// The ACP protocol version chasm speaks.
pub const PROTOCOL_VERSION: u64 = 1;

/// JSON-RPC's "method not found": chasm's answer to an agent request it
/// doesn't serve, so the agent never waits on it.
pub const METHOD_NOT_FOUND: i64 = -32601;

/// A JSON-RPC request ID. A number and a string with the same digits are
/// different IDs.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Id {
    Num(i64),
    Str(String),
}

impl Id {
    pub fn from_value(v: &Value) -> Option<Self> {
        match v {
            Value::Number(n) => n.as_i64().map(Self::Num),
            Value::String(s) => Some(Self::Str(s.clone())),
            _ => None,
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Self::Num(n) => json!(n),
            Self::Str(s) => json!(s),
        }
    }

    /// The ID as a [`RequestId`](chasm_model::RequestId)'s `provider`: a
    /// number as `#` and its digits, a string as is, or with one more `#`
    /// if it starts with one, so [`Id::from_provider`] reads it back.
    pub fn provider(&self) -> String {
        match self {
            Self::Num(n) => format!("#{n}"),
            Self::Str(s) if s.starts_with('#') => format!("#{s}"),
            Self::Str(s) => s.clone(),
        }
    }

    /// The ID [`Id::provider`] gave `provider`.
    pub fn from_provider(provider: &str) -> Self {
        match provider.strip_prefix('#') {
            Some(rest) if rest.starts_with('#') => Self::Str(rest.to_owned()),
            Some(rest) if let Ok(n) = rest.parse() => Self::Num(n),
            _ => Self::Str(provider.to_owned()),
        }
    }

    /// The ID as text: a string as is, a number in decimal.
    pub fn text(&self) -> String {
        match self {
            Self::Num(n) => n.to_string(),
            Self::Str(s) => s.clone(),
        }
    }
}

impl From<&str> for Id {
    fn from(s: &str) -> Self {
        Self::Str(s.to_owned())
    }
}

impl From<i64> for Id {
    fn from(n: i64) -> Self {
        Self::Num(n)
    }
}

/// A JSON-RPC error object.
#[derive(Clone, Debug, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

/// One JSON-RPC message.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    Request {
        id: Id,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    Response {
        id: Id,
        result: Result<Value, RpcError>,
    },
}

impl Message {
    /// Parses one line, with or without its line ending. `None` if it isn't
    /// a JSON-RPC message.
    pub fn parse(line: &[u8]) -> Option<Self> {
        let line = line.strip_suffix(b"\n").unwrap_or(line);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        Self::from_value(serde_json::from_slice(line).ok()?)
    }

    /// The message `v` is, or `None` if it isn't a JSON-RPC 2.0 one.
    pub fn from_value(v: Value) -> Option<Self> {
        let Value::Object(mut obj) = v else {
            return None;
        };
        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return None;
        }
        let params = obj.remove("params").unwrap_or(Value::Null);
        let id = match obj.get("id") {
            Some(id) => Some(Id::from_value(id)?),
            None => None,
        };
        if let Some(Value::String(method)) = obj.remove("method") {
            return Some(match id {
                Some(id) => Self::Request { id, method, params },
                None => Self::Notification { method, params },
            });
        }
        let id = id?;
        let error = obj.remove("error").filter(|e| !e.is_null());
        let result = match (obj.remove("result"), error) {
            (_, Some(mut error)) => Err(RpcError {
                code: error["code"].as_i64().unwrap_or(0),
                message: error["message"].as_str().unwrap_or_default().to_owned(),
                data: error.as_object_mut().and_then(|e| e.remove("data")),
            }),
            (Some(result), None) => Ok(result),
            (None, None) => return None,
        };
        Some(Self::Response { id, result })
    }

    pub fn to_value(&self) -> Value {
        match self {
            Self::Request { id, method, params } => {
                json!({"jsonrpc": "2.0", "id": id.to_value(), "method": method, "params": params})
            }
            Self::Notification { method, params } => {
                json!({"jsonrpc": "2.0", "method": method, "params": params})
            }
            Self::Response { id, result } => match result {
                Ok(result) => json!({"jsonrpc": "2.0", "id": id.to_value(), "result": result}),
                Err(e) => {
                    let mut response = json!({"jsonrpc": "2.0", "id": id.to_value(),
                        "error": {"code": e.code, "message": e.message}});
                    if let Some(data) = &e.data {
                        response["error"]["data"] = data.clone();
                    }
                    response
                }
            },
        }
    }

    /// The message as one NDJSON line, with its `\n`.
    pub fn to_line(&self) -> Vec<u8> {
        chasm_model::ndjson_line(&self.to_value())
    }
}

fn request(id: Id, method: &str, params: Value) -> Message {
    Message::Request {
        id,
        method: method.to_owned(),
        params,
    }
}

fn response(id: Id, result: Value) -> Message {
    Message::Response {
        id,
        result: Ok(result),
    }
}

/// The handshake's first request. chasm serves no files or terminals, and
/// takes questions as form elicitations.
pub fn initialize(id: Id, client_name: &str, client_version: &str) -> Message {
    request(
        id,
        "initialize",
        json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": {
                "fs": {"readTextFile": false, "writeTextFile": false},
                "terminal": false,
                "elicitation": {"form": {}},
            },
            "clientInfo": {"name": client_name, "version": client_version},
        }),
    )
}

pub fn new_session(id: Id, cwd: &str) -> Message {
    request(id, "session/new", json!({"cwd": cwd, "mcpServers": []}))
}

/// A new session with all of the agent's session `session`, which stays
/// as it is (`session/fork`), without replaying it.
pub fn fork_session(id: Id, session: &str, cwd: &str) -> Message {
    request(
        id,
        "session/fork",
        json!({"sessionId": session, "cwd": cwd, "mcpServers": []}),
    )
}

/// Reopens the agent's session `session`, without replaying it.
pub fn resume_session(id: Id, session: &str, cwd: &str) -> Message {
    request(
        id,
        "session/resume",
        json!({"sessionId": session, "cwd": cwd, "mcpServers": []}),
    )
}

/// A new, empty session in place of the one `opened` (chasm's
/// `session/new`, `session/resume` or `session/fork` request) opened, with
/// that request's settings, for the user's `/clear` that `action` sent.
/// The action goes in `_meta`, where [`prompt_action`] finds it: a
/// `session/new` naming one is a clear. `None` if `opened` opened no
/// session.
pub fn clear_session(id: Id, action: ActionId, opened: &Value) -> Option<Message> {
    let method = opened["method"].as_str()?;
    if !["session/new", "session/resume", "session/fork"].contains(&method) {
        return None;
    }
    let mut params = opened["params"].as_object()?.clone();
    params.remove("sessionId");
    let meta = params.entry("_meta").or_insert_with(|| json!({}));
    if !meta.is_object() {
        *meta = json!({});
    }
    meta["chasm"] = json!({"action": action.to_string()});
    Some(request(id, "session/new", Value::Object(params)))
}

/// A prompt, carrying the chasm action that sent it in `_meta`, where
/// [`prompt_action`] finds it.
pub fn prompt(id: Id, session: &str, text: &str, action: Option<ActionId>) -> Message {
    prompt_blocks(id, session, vec![text_block(text)], action)
}

/// A text content block.
pub fn text_block(text: &str) -> Value {
    json!({"type": "text", "text": text})
}

/// An image content block of base64 `data`, for an agent whose
/// `promptCapabilities` take images.
pub fn image_block(media_type: &str, data: &str) -> Value {
    json!({"type": "image", "mimeType": media_type, "data": data})
}

/// `session/prompt` with content `blocks`, in order.
pub fn prompt_blocks(
    id: Id,
    session: &str,
    blocks: Vec<Value>,
    action: Option<ActionId>,
) -> Message {
    let mut params = json!({
        "sessionId": session,
        "prompt": blocks,
    });
    if let Some(action) = action {
        params["_meta"] = json!({"chasm": {"action": action.to_string()}});
    }
    request(id, "session/prompt", params)
}

/// The chasm action a `session/prompt`'s params carry.
pub fn prompt_action(params: &Value) -> Option<ActionId> {
    params["_meta"]["chasm"]["action"].as_str()?.parse().ok()
}

/// The text of a `session/prompt`'s params: its text blocks, joined.
pub fn prompt_text(params: &Value) -> String {
    params["prompt"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Sets the session's config option `option`, such as its `mode`, to
/// `value`, one of the values the agent listed for it.
pub fn set_config_option(id: Id, session: &str, option: &str, value: &str) -> Message {
    request(
        id,
        "session/set_config_option",
        json!({"sessionId": session, "configId": option, "value": value}),
    )
}

/// Cancels the session's running prompt. A notification: the prompt's
/// reply says how it ended.
pub fn cancel(session: &str) -> Message {
    Message::Notification {
        method: "session/cancel".to_owned(),
        params: json!({"sessionId": session}),
    }
}

/// Answers `session/request_permission` `id` with option `option_id`.
pub fn permission_selected(id: Id, option_id: &str) -> Message {
    response(
        id,
        json!({"outcome": {"outcome": "selected", "optionId": option_id}}),
    )
}

/// Answers `session/request_permission` `id` as cancelled, as a client
/// does for a prompt it cancelled.
pub fn permission_cancelled(id: Id) -> Message {
    response(id, json!({"outcome": {"outcome": "cancelled"}}))
}

/// Accepts form elicitation `id` with `content`, the form's fields.
pub fn elicitation_accept(id: Id, content: Map<String, Value>) -> Message {
    response(id, json!({"action": "accept", "content": content}))
}

/// Declines form elicitation `id`.
pub fn elicitation_decline(id: Id) -> Message {
    response(id, json!({"action": "decline"}))
}

/// Refuses request `id`.
pub fn error(id: Id, code: i64, message: &str) -> Message {
    Message::Response {
        id,
        result: Err(RpcError {
            code,
            message: message.to_owned(),
            data: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip_and_keep_their_id_type() {
        let action: ActionId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        for msg in [
            initialize(Id::Num(1), "chasm", "0.1.0"),
            new_session("chasm-a".into(), "/w"),
            resume_session(2.into(), "s", "/w"),
            prompt("chasm-b".into(), "s", "hi", Some(action)),
            cancel("s"),
            permission_selected("1".into(), "allow"),
            permission_cancelled("1".into()),
            elicitation_accept("2".into(), Map::new()),
            elicitation_decline("2".into()),
            error("3".into(), METHOD_NOT_FOUND, "no"),
        ] {
            let line = msg.to_line();
            assert_eq!(line.last(), Some(&b'\n'));
            assert_eq!(Message::parse(&line), Some(msg));
        }
        let Message::Request { params, .. } = prompt(1.into(), "s", "hi", Some(action)) else {
            unreachable!()
        };
        assert_eq!(prompt_action(&params), Some(action));
        assert_eq!(prompt_text(&params), "hi");
        assert_ne!(Id::from("1"), Id::from(1));
        for id in [
            Id::from(7),
            Id::from(-7),
            Id::from("7"),
            Id::from("#7"),
            Id::from("##x"),
            Id::from(""),
        ] {
            assert_eq!(Id::from_provider(&id.provider()), id, "{id:?}");
        }
        assert_ne!(Id::from(7).provider(), Id::from("#7").provider());
    }

    #[test]
    fn a_clear_opens_a_new_session_as_the_run_opened_its_own() {
        let action: ActionId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        let mut resumed = resume_session(1.into(), "s", "/w").to_value();
        resumed["params"]["_meta"] = json!({"agent": {"append": "hint"}});
        let Some(Message::Request { id, method, params }) =
            clear_session("c".into(), action, &resumed)
        else {
            panic!("no clear");
        };
        assert_eq!((id, method.as_str()), (Id::from("c"), "session/new"));
        assert_eq!(
            params,
            json!({"cwd": "/w", "mcpServers": [], "_meta": {
                "agent": {"append": "hint"},
                "chasm": {"action": action.to_string()},
            }})
        );
        assert_eq!(prompt_action(&params), Some(action));
        let prompted = prompt(1.into(), "s", "hi", None).to_value();
        assert_eq!(clear_session("c".into(), action, &prompted), None);
    }

    #[test]
    fn error_data_distinguishes_null_from_absent() {
        let mut response = error(1.into(), METHOD_NOT_FOUND, "no").to_value();
        assert!(response["error"].get("data").is_none());
        response["error"]["data"] = Value::Null;
        assert_eq!(
            Message::from_value(response.clone()).unwrap().to_value(),
            response
        );
    }

    #[test]
    fn non_messages_are_none() {
        for line in [
            &b"not json"[..],
            b"[]",
            b"{}",
            b"{\"id\":1}",
            b"{\"result\":1}",
        ] {
            assert_eq!(
                Message::parse(line),
                None,
                "{}",
                String::from_utf8_lossy(line)
            );
        }
    }
}
