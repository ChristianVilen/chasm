//! Envelopes of the stream-json control protocol and the few frame fields
//! that need interpreting.

use serde_json::{Value, json};

/// Part of a user message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    Text(String),
    /// Base64 image data.
    Image {
        media_type: String,
        data: String,
    },
}

/// `value` as one stdin line.
fn line(value: Value) -> String {
    let mut line = value.to_string();
    line.push('\n');
    line
}

/// A user message. Text alone is sent as a string. claude keeps `uuid`: it
/// comes back on the `--replay-user-messages` echo and names the message's
/// line in the session JSONL, and a uuid claude has seen is not run again.
pub fn user_message(content: &[Content], uuid: Option<&str>) -> String {
    let content = match content {
        [Content::Text(text)] => json!(text),
        content => json!(
            content
                .iter()
                .map(|part| match part {
                    Content::Text(text) => json!({"type": "text", "text": text}),
                    Content::Image { media_type, data } => json!({"type": "image", "source": {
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
        let line = |content: &[Content], uuid| -> Value {
            serde_json::from_str(&user_message(content, uuid)).unwrap()
        };
        let text = [Content::Text("hi".into())];
        assert_eq!(line(&text, None)["message"]["content"], json!("hi"));
        assert!(line(&text, None).get("uuid").is_none());
        assert_eq!(line(&text, Some("u-1"))["uuid"], json!("u-1"));
        let content = [
            Content::Text("look".into()),
            Content::Image {
                media_type: "image/png".into(),
                data: "iVBOR".into(),
            },
            Content::Text("and".into()),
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

    #[test]
    fn results() {
        // Recorded from 2.1.293: a missing login, an interrupt, a success.
        let auth = json!({"type": "result", "subtype": "success", "is_error": true,
            "result": "Not logged in · Please run /login", "terminal_reason": "api_error"});
        let aborted = json!({"type": "result", "subtype": "error_during_execution",
            "is_error": true, "terminal_reason": "aborted_streaming",
            "errors": ["[ede_diagnostic] result_type=user"]});
        let missing = json!({"type": "result", "subtype": "error_during_execution",
            "is_error": true, "num_turns": 0,
            "errors": ["No conversation found with session ID: x"]});
        let done = json!({"type": "result", "subtype": "success", "is_error": false,
            "result": "OK", "terminal_reason": "completed"});
        assert_eq!(
            result_error(&auth).as_deref(),
            Some("Not logged in · Please run /login")
        );
        assert!(!result_aborted(&auth));
        assert!(result_aborted(&aborted));
        assert_eq!(
            result_error(&missing).as_deref(),
            Some("No conversation found with session ID: x")
        );
        assert_eq!(result_error(&done), None);
        assert!(!result_aborted(&done));
    }
}
