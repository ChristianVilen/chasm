//! Codex's request_user_input_async emits an agent message. Its reply is
//! user text, in the same envelope on turn/start and turn/steer.

use chasm_model::{AsyncQuestion, ItemBody};
use serde_json::{Value, json};

const START: &str = "<send_user_message_question_reply>";
const END: &str = "</send_user_message_question_reply>";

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

/// Match Codex's AnsweredQuestion limits on model-authored framing.
pub fn reply(q: &AsyncQuestion, answer: &str) -> String {
    let end = q.title.floor_char_boundary(q.title.len().min(512));
    let title = q.title[..end].replace(['\n', '\r'], " ");
    if q.id.len() > 512 {
        return format!("> {title}\n\n{answer}");
    }
    let body = json!([{"questionItemId": q.id, "question": title, "answer": answer}]);
    format!("{START}\n{body}\n{END}")
}

pub struct Reply {
    pub id: String,
    pub question: String,
    pub answer: String,
}

/// Only whole envelopes count. A quoted example in a prompt is just text.
pub fn replies(text: &str) -> Option<Vec<Reply>> {
    let body = text.trim().strip_prefix(START)?.strip_suffix(END)?;
    let value: Value = serde_json::from_str(body).ok()?;
    let replies = match &value {
        Value::Array(values) if !values.is_empty() => values.as_slice(),
        Value::Object(_) => std::slice::from_ref(&value),
        _ => return None,
    };
    replies
        .iter()
        .map(|v| {
            Some(Reply {
                id: v["questionItemId"].as_str()?.to_owned(),
                question: v["question"].as_str()?.to_owned(),
                answer: v["answer"].as_str()?.to_owned(),
            })
        })
        .collect()
}

pub fn display(text: &str) -> Option<String> {
    Some(
        replies(text)?
            .into_iter()
            .map(|r| format!("> {}\n\n{}", r.question, r.answer))
            .collect::<Vec<_>>()
            .join("\n\n"),
    )
}
