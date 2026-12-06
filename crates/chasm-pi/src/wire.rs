//! The commands chasm writes to `pi --mode rpc`, one JSON object per line.
//!
//! Every command chasm writes carries an `id`, which Pi's response repeats.
//! Pi ignores fields it doesn't know, so a prompt carries the chasm action
//! it is for as `chasm.action`, which the mapper reads back.

use chasm_model::ActionId;
use serde_json::{Value, json};

/// How a prompt sent while the agent runs joins its run: Pi delivers it
/// after the tool calls running finish. Sent while the agent is idle, it
/// starts a run.
const STEER: &str = "steer";

/// `msg` as the line written for it.
pub fn line(msg: &Value) -> Vec<u8> {
    let mut line = msg.to_string().into_bytes();
    line.push(b'\n');
    line
}

/// A prompt of `text` and `images` (`(media type, base64 data)`), for
/// chasm action `action`.
pub fn prompt(id: &str, action: ActionId, text: &str, images: &[(&str, &str)]) -> Value {
    let mut msg = json!({
        "id": id,
        "type": "prompt",
        "message": text,
        "streamingBehavior": STEER,
        "chasm": {"action": action.to_string()},
    });
    if !images.is_empty() {
        msg["images"] = images
            .iter()
            .map(|(mime, data)| json!({"type": "image", "data": data, "mimeType": mime}))
            .collect();
    }
    msg
}

/// The chasm action a prompt chasm wrote carries.
pub fn prompt_action(msg: &Value) -> Option<ActionId> {
    msg["chasm"]["action"].as_str()?.parse().ok()
}

/// Stops the agent's run: drops the prompts waiting to steer it, then
/// aborts it, as two lines.
pub fn interrupt(id: &str) -> Vec<u8> {
    let mut out = line(&json!({"id": format!("{id}-clear"), "type": "clear_queue"}));
    out.extend(line(&json!({"id": id, "type": "abort"})));
    out
}

/// What a run asks Pi before it takes prompts: the models it can switch
/// to, the commands a prompt can name, then its session's state, whose
/// answer readies the run. Three lines, their IDs `id` with a suffix.
pub fn handshake(id: &str) -> Vec<u8> {
    let mut out = line(&json!({"id": format!("{id}-models"), "type": "get_available_models"}));
    out.extend(line(
        &json!({"id": format!("{id}-commands"), "type": "get_commands"}),
    ));
    out.extend(line(&json!({"id": id, "type": "get_state"})));
    out
}

/// Switches the session to `model`, `<provider>/<model ID>` as
/// [`chasm_model::ModelOption::id`] names it. `None` for a model without a
/// provider.
pub fn set_model(id: &str, model: &str) -> Option<Value> {
    let (provider, model_id) = model.split_once('/')?;
    if provider.is_empty() || model_id.is_empty() {
        return None;
    }
    Some(json!({"id": id, "type": "set_model", "provider": provider, "modelId": model_id}))
}

/// Sets the session's thinking level, which Pi clamps to one the model
/// takes.
pub fn set_thinking_level(id: &str, level: &str) -> Value {
    json!({"id": id, "type": "set_thinking_level", "level": level})
}

/// Answers an extension's dialog `id` with `value`: the option chosen or
/// the text entered.
pub fn ui_value(id: &str, value: &str) -> Value {
    json!({"type": "extension_ui_response", "id": id, "value": value})
}

/// Answers an extension's confirmation `id`.
pub fn ui_confirmed(id: &str, confirmed: bool) -> Value {
    json!({"type": "extension_ui_response", "id": id, "confirmed": confirmed})
}

/// Dismisses an extension's dialog `id` unanswered.
pub fn ui_cancelled(id: &str) -> Value {
    json!({"type": "extension_ui_response", "id": id, "cancelled": true})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_steers_and_names_its_action() {
        let action: ActionId = "01ARZ3NDEKTSV4RRFFQ69G5FAV".parse().unwrap();
        let msg = prompt("p", action, "hi", &[("image/png", "AAAA")]);
        assert_eq!(msg["streamingBehavior"], "steer");
        assert_eq!(prompt_action(&msg), Some(action));
        assert_eq!(
            msg["images"],
            json!([{"type": "image", "data": "AAAA", "mimeType": "image/png"}])
        );
        assert!(prompt("p", action, "hi", &[]).get("images").is_none());
    }

    #[test]
    fn a_model_names_its_provider() {
        assert_eq!(
            set_model("m", "openai-codex/gpt-6.2-astra"),
            Some(
                json!({"id": "m", "type": "set_model", "provider": "openai-codex", "modelId": "gpt-6.2-astra"})
            )
        );
        // Model IDs may hold slashes themselves.
        assert_eq!(set_model("m", "openrouter/a/b").unwrap()["modelId"], "a/b");
        assert_eq!(set_model("m", "opus"), None);
        assert_eq!(set_model("m", "/x"), None);
    }

    #[test]
    fn multi_line_writes_end_each_line() {
        for bytes in [interrupt("i"), handshake("h")] {
            let text = String::from_utf8(bytes).unwrap();
            assert!(text.ends_with('\n'));
            for l in text.lines() {
                serde_json::from_str::<Value>(l).unwrap();
            }
        }
    }
}
