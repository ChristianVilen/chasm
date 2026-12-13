//! Codex's request_user_input_async emits an agent message. Its reply is
//! user text, in the same envelope on turn/start and turn/steer.

use chasm_model::{AsyncQuestion, ItemBody};
use serde_json::{Value, json};

pub(crate) fn message(native: &str, item: &Value) -> Option<ItemBody> {
    if item["delivery"] != "async" || native.is_empty() {
        return None;
    }
    let asked = item["questions"].as_array().filter(|qs| !qs.is_empty())?;
    let mut questions = Vec::new();
    let mut rendered = Vec::new();
    for (index, q) in asked.iter().enumerate() {
        let title = q["title"].as_str().filter(|s| !s.trim().is_empty())?;
        let options: Vec<String> = match &q["options"] {
            Value::Null => Vec::new(),
            Value::Array(values) => values
                .iter()
                .map(|v| Some(v.as_str()?.to_owned()))
                .collect::<Option<_>>()?,
            _ => return None,
        };
        if options.iter().any(|s| s.trim().is_empty()) {
            return None;
        }
        let mut lines = vec![title.to_owned()];
        lines.extend(options.iter().map(|s| format!("- {s}")));
        rendered.push(lines.join("\n"));
        questions.push(AsyncQuestion {
            id: json!(["request_user_input_async", native, index]).to_string(),
            title: title.to_owned(),
            options,
        });
    }
    // Codex renders the questions into text too. Keep any introduction
    // without drawing those titles and bullets a second time.
    let text = item["text"].as_str().unwrap_or_default().trim_end();
    let context = text
        .strip_suffix(rendered.join("\n\n").trim_end())
        .unwrap_or(text);
    Some(ItemBody::AsyncQuestions {
        context: context.trim_end().to_owned(),
        questions,
    })
}
