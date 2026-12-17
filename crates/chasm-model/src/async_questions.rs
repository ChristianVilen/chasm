//! The reply envelope used by inline questions. A reply is a user message
//! on both a new turn and a steer.

use std::borrow::Cow;

use serde_json::{Value, json};

use crate::{AsyncQuestion, Attachment, PendingQuestion};

/// Opens a reply envelope. A message holding it may need reading whole
/// for [`shown_with`].
pub const START: &str = "<send_user_message_question_reply>";
const END: &str = "</send_user_message_question_reply>";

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

/// Leaves the questions in `open` that a user message `text` doesn't
/// settle: a structured reply settles only its own questions, and any
/// other message moves past them all.
pub fn settle(open: &mut Vec<PendingQuestion>, text: &str) {
    if open.is_empty() {
        return;
    }
    match replies(text) {
        Some(batch) => open.retain(|q| !batch.iter().any(|r| r.id == q.id)),
        None => open.clear(),
    }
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

/// The text a chat shows of a prompt sent with `attachments`: of a
/// question reply its questions and answers ([`display`]), of a browser
/// note its comment ([`crate::browser_note::shown_with`]).
pub fn shown_with<'a>(text: &'a str, attachments: &[Attachment]) -> Cow<'a, str> {
    match display(text) {
        Some(reply) => Cow::Owned(reply),
        None => Cow::Borrowed(crate::browser_note::shown_with(text, attachments)),
    }
}
