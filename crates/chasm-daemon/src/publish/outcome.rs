//! What a request asked and how it was answered, for a chat other than its
//! session's own that tells of it ([`FetchReq::RequestOutcome`]).
//!
//! [`FetchReq::RequestOutcome`]: chasm_protocol::FetchReq::RequestOutcome

use chasm_model::{ActionId, ItemBody, ItemId, Request, RequestId, Resolution};
use chasm_protocol::{AnsweredBy, FetchBody, FetchError, RequestOutcome};
use rusqlite::{Connection, OptionalExtension};
use serde_json::Value;

use super::session::Items;

pub(super) fn read(
    items: &Items,
    db: &Connection,
    request: &RequestId,
    whole: bool,
) -> Result<FetchBody, FetchError> {
    let internal = |message: String| FetchError::Internal { message };
    let item = items.item(&ItemId::request(request)).map_err(internal)?;
    let Some(item) = item.map(|item| item.into_owned()) else {
        return Err(FetchError::NotFound {});
    };
    let ItemBody::Request {
        req, resolution, ..
    } = item.body
    else {
        return Err(FetchError::NotFound {});
    };
    let by = match &resolution {
        Some(
            Resolution::Approved { action, .. }
            | Resolution::Denied { action, .. }
            | Resolution::Answered { action, .. },
        ) => (action.map(|action| answered_by(db, action)).transpose())
            .map_err(|e| internal(e.to_string()))?
            .flatten(),
        _ => None,
    };
    Ok(FetchBody::RequestOutcome(Box::new(RequestOutcome {
        req: if whole { req } else { cut(req) },
        opened_ms: item.at_ms,
        resolution,
        by,
    })))
}

/// Who gave the answer `action`, when not the user in the session's own
/// chat.
fn answered_by(db: &Connection, action: ActionId) -> rusqlite::Result<Option<AnsweredBy>> {
    db.query_row(
        "SELECT from_session, 1 FROM agent_answers WHERE action_id = ?1 \
         UNION ALL SELECT chat, 0 FROM chat_answers WHERE action_id = ?1",
        [action.to_string()],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?)),
    )
    .optional()
    .map(|row| {
        let (session, agent) = row?;
        let session = session.parse().ok()?;
        Some(match agent {
            true => AnsweredBy::Agent { session },
            false => AnsweredBy::Chat { session },
        })
    })
}

/// `req` with each of its texts cut to [`RequestOutcome::TEXT_CHARS`].
fn cut(mut req: Request) -> Request {
    match &mut req {
        Request::Approval { input, .. } => cut_value(input),
        Request::Question { questions } => {
            for question in questions {
                cut_text(&mut question.question);
            }
        }
        Request::Interactive {} | Request::Unsupported { .. } => {}
    }
    req
}

fn cut_value(value: &mut Value) {
    match value {
        Value::String(text) => cut_text(text),
        Value::Array(values) => values.iter_mut().for_each(cut_value),
        Value::Object(fields) => fields.values_mut().for_each(cut_value),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn cut_text(text: &mut String) {
    if let Some((end, _)) = text.char_indices().nth(RequestOutcome::TEXT_CHARS) {
        text.truncate(end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_texts_of_a_request_are_cut_at_a_character() {
        let long = "é".repeat(RequestOutcome::TEXT_CHARS + 1);
        let mut value = serde_json::json!({
            "file_path": "/a",
            "edits": [{ "new_string": long }],
            "replace_all": true,
        });
        cut_value(&mut value);
        assert_eq!(
            value,
            serde_json::json!({
                "file_path": "/a",
                "edits": [{ "new_string": "é".repeat(RequestOutcome::TEXT_CHARS) }],
                "replace_all": true,
            })
        );
    }
}
