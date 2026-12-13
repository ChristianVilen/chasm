//! Negative replies used both by the daemon and by a shim retiring a request.
use serde_json::{Value, json};

pub enum Cancellation {
    User,
    Interrupted,
    NonInteractive,
}

pub fn cancel(frame: &Value, cause: Cancellation) -> Value {
    if frame["type"] == "control_request" {
        let response = if frame["request"]["subtype"] == "request_user_dialog" {
            json!({"behavior":"cancelled"})
        } else {
            json!({"action":"cancel"})
        };
        return json!({"type":"control_response","response":{"request_id":frame["request_id"],"subtype":"success","response":response}});
    }
    let result = if frame["method"] == "item/permissions/requestApproval" {
        json!({"permissions":{},"scope":"turn"})
    } else if frame["params"]["_meta"]["codex_approval_kind"] == "mcp_tool_call" {
        let reason = match cause {
            Cancellation::User => "user",
            Cancellation::Interrupted => "interrupted",
            Cancellation::NonInteractive => "non_interactive",
        };
        json!({"action":"cancel","content":null,"_meta":{"codex_approval_cancellation_reason":reason}})
    } else {
        json!({"action":"cancel"})
    };
    json!({"id":frame["id"],"result":result})
}
