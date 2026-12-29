//! Envelopes of Claude Code's stream-json control protocol and the few frame
//! fields that need interpreting.
//!
//! Protocol notes, as observed (against Claude Code 2.1.293):
//!
//! - Permission callbacks (`can_use_tool`) arrive as control requests on
//!   stdout and block the run until answered. The CLI withdraws a pending
//!   one with `control_cancel_request`.
//! - Closing stdin doesn't cancel a run; the CLI finishes it first.
//! - `--resume <id>` keeps the session id. Synthetic lines for a call cut
//!   off by a crash go to the session JSONL only, never to stdout.

use chasm_model::PromptContent;
use serde_json::{Value, json};

/// `value` as one stdin line.
fn line(value: Value) -> String {
    String::from_utf8(chasm_model::ndjson_line(&value)).expect("valid UTF-8 JSON")
}

/// The UUID prefix for `/compact` prompts Chasm sends while a chat is idle:
/// zeroed top 16 bits never collide with a ULID timestamp (`ActionId::user_uuid`),
/// and version/variant bits produce a valid RFC 4122 v4 UUID.
const IDLE_COMPACT_UUID_PREFIX: &str = "0000c049-ac70-4";

/// Deterministic valid RFC 4122 v4 UUID for an idle-compaction `/compact`
/// write derived from its outbox `req_id`.
pub fn idle_compact_uuid(req_id: u128) -> String {
    let mut b = req_id.to_be_bytes();
    b[0..6].copy_from_slice(&[0x00, 0x00, 0xc0, 0x49, 0xac, 0x70]);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

/// Whether `uuid` was produced by [`idle_compact_uuid`].
pub fn is_idle_compact_uuid(uuid: &str) -> bool {
    uuid.len() == 36
        && uuid.starts_with(IDLE_COMPACT_UUID_PREFIX)
        && uuid.as_bytes()[18] == b'-'
        && uuid.as_bytes()[23] == b'-'
}

/// A user message. Text alone is sent as a string. claude keeps `uuid`: it
/// comes back on the `--replay-user-messages` echo and names the message's
/// line in the session JSONL, and a uuid claude has seen is not run again.
pub fn user_message(content: &[PromptContent], uuid: Option<&str>) -> String {
    let content = match content {
        [PromptContent::Text(text)] => json!(text),
        content => json!(
            content
                .iter()
                .map(|part| match part {
                    PromptContent::Text(text) => json!({"type": "text", "text": text}),
                    PromptContent::Image { media_type, data } =>
                        json!({"type": "image", "source": {
                            "type": "base64",
                            "media_type": media_type,
                            "data": data,
                        }}),
                })
                .collect::<Vec<_>>()
        ),
    };
    let mut message = json!({
        "type": "user",
        "session_id": "",
        "parent_tool_use_id": null,
        "message": {"role": "user", "content": content},
    });
    if let Some(uuid) = uuid {
        message["uuid"] = json!(uuid);
    }
    line(message)
}

/// Whether a run's `result` says it was interrupted (`aborted_streaming`,
/// `aborted_tools`).
pub fn result_aborted(result: &Value) -> bool {
    result["terminal_reason"]
        .as_str()
        .is_some_and(|reason| reason.starts_with("aborted"))
}

/// The error a `result` reports. A failed login gives `is_error` with
/// subtype `success`, so the subtype isn't consulted.
pub fn result_error(result: &Value) -> Option<String> {
    if result["is_error"] != true {
        return None;
    }
    let text = result["result"].as_str().filter(|text| !text.is_empty());
    let errors = result["errors"].as_array().map(|errors| {
        errors
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("; ")
    });
    Some(
        text.map(str::to_owned)
            .or(errors.filter(|errors| !errors.is_empty()))
            .unwrap_or_else(|| "the run failed".into()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_messages_carry_text_images_and_uuid() {
        let line = |content: &[PromptContent], uuid| -> Value {
            serde_json::from_str(&user_message(content, uuid)).unwrap()
        };
        let text = [PromptContent::Text("hi".into())];
        assert_eq!(line(&text, None)["message"]["content"], json!("hi"));
        assert!(line(&text, None).get("uuid").is_none());
        assert_eq!(line(&text, Some("u-1"))["uuid"], json!("u-1"));
        let content = [
            PromptContent::Text("look".into()),
            PromptContent::Image {
                media_type: "image/png".into(),
                data: "iVBOR".into(),
            },
            PromptContent::Text("and".into()),
        ];
        assert_eq!(
            line(&content, None)["message"]["content"],
            json!([
                {"type": "text", "text": "look"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png",
                    "data": "iVBOR"}},
                {"type": "text", "text": "and"},
            ])
        );
    }
}
