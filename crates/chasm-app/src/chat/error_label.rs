//! A short label for an agent's error message: harnesses pass a
//! provider's error on as text, often with its JSON body, as in
//! `API Error: 529 {"type":"error","error":{"type":"overloaded_error",…}}`.

use serde_json::Value;

/// How long a provider's own message may be to stand as the label.
const MESSAGE_MAX: usize = 80;

/// A short label for `message`, such as "API overloaded (529)", when it
/// has a known shape: an Anthropic or OpenAI error body, or an HTTP
/// status after "error", "status", "code" or "HTTP". `None` for any
/// other message, which is best shown as it is.
pub(crate) fn error_label(message: &str) -> Option<String> {
    let (prefix, body) = match message.find('{') {
        Some(at) => (&message[..at], json_at(&message[at..])),
        None => (message, None),
    };
    let error = body.as_ref().map(|b| match b.get("error") {
        Some(e @ Value::Object(_)) => e,
        _ => b,
    });
    let field = |name| error.and_then(|e| e.get(name)?.as_str());
    let kind = field("type").or_else(|| field("code"));
    let status = http_status(prefix).or_else(|| {
        let n = body.as_ref()?.get("status")?.as_u64()?;
        u16::try_from(n).ok().filter(|n| (400..600).contains(n))
    });
    let said = field("message")
        .map(str::trim)
        .filter(|m| !m.is_empty() && m.len() <= MESSAGE_MAX && !m.contains('\n'));
    // A type the API gave names the error; else what it said, which tells
    // best what was wrong with a refused request.
    let label = (kind.and_then(kind_label))
        .or(said)
        .or_else(|| status.and_then(status_label))?;
    Some(match status {
        Some(status) => format!("{label} ({status})"),
        None => label.to_owned(),
    })
}

/// The JSON value at the start of `text`, whatever follows it.
fn json_at(text: &str) -> Option<Value> {
    let mut values = serde_json::Deserializer::from_str(text).into_iter::<Value>();
    values.next()?.ok().filter(Value::is_object)
}

/// An HTTP error status in `text`: a number from 400 to 599 right after
/// a word that says it is one.
fn http_status(text: &str) -> Option<u16> {
    let words: Vec<&str> = text.split_whitespace().collect();
    words.windows(2).find_map(|pair| {
        let before = pair[0]
            .trim_end_matches(|c: char| !c.is_alphanumeric())
            .to_ascii_lowercase();
        let n: u16 = pair[1]
            .trim_end_matches(|c: char| !c.is_ascii_digit())
            .parse()
            .ok()?;
        (matches!(before.as_str(), "error" | "status" | "code" | "http") && (400..600).contains(&n))
            .then_some(n)
    })
}

/// What an error type from Anthropic or OpenAI means.
fn kind_label(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "overloaded_error" => "API overloaded",
        "rate_limit_error" | "rate_limit_exceeded" => "Rate limited",
        "api_error" | "server_error" => "API error",
        "authentication_error" | "invalid_api_key" => "Authentication failed",
        "permission_error" => "Permission denied",
        "not_found_error" | "model_not_found" => "Not found",
        "request_too_large" => "Request too large",
        "billing_error" | "insufficient_quota" => "Out of credits",
        "timeout_error" => "Request timed out",
        _ => return None,
    })
}

/// What an HTTP error status means.
fn status_label(status: u16) -> Option<&'static str> {
    Some(match status {
        400 => "Bad request",
        401 => "Authentication failed",
        402 => "Out of credits",
        403 => "Permission denied",
        404 => "Not found",
        408 => "Request timed out",
        413 => "Request too large",
        429 => "Rate limited",
        500 => "API error",
        502 => "Bad gateway",
        503 => "API unavailable",
        504 => "Gateway timed out",
        529 => "API overloaded",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::error_label;

    #[test]
    fn anthropic_errors_name_their_type_and_status() {
        let overloaded = r#"API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"},"request_id":"req_1"}"#;
        assert_eq!(
            error_label(overloaded).as_deref(),
            Some("API overloaded (529)")
        );
        let server =
            r#"API Error: 500 {"type":"error","error":{"type":"api_error","message":"Internal"}}"#;
        assert_eq!(error_label(server).as_deref(), Some("API error (500)"));
    }

    #[test]
    fn an_invalid_request_says_what_the_api_said() {
        let invalid = r#"API Error: 400 {"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 210000 tokens > 200000 maximum"}}"#;
        assert_eq!(
            error_label(invalid).as_deref(),
            Some("prompt is too long: 210000 tokens > 200000 maximum (400)")
        );
    }

    #[test]
    fn openai_errors_are_read_too() {
        let quota = r#"unexpected status 429 Too Many Requests: {"error":{"message":"You exceeded your current quota","type":"insufficient_quota","code":"insufficient_quota"}}"#;
        assert_eq!(error_label(quota).as_deref(), Some("Out of credits (429)"));
        let unknown = r#"{"error":{"message":"The server had an error","type":null}}"#;
        assert_eq!(
            error_label(unknown).as_deref(),
            Some("The server had an error")
        );
    }

    #[test]
    fn a_bare_status_is_named() {
        assert_eq!(
            error_label("unexpected status 503 Service Unavailable").as_deref(),
            Some("API unavailable (503)")
        );
        assert_eq!(
            error_label("HTTP 502: bad gateway").as_deref(),
            Some("Bad gateway (502)")
        );
    }

    #[test]
    fn other_messages_have_no_label() {
        for message in [
            "API Error: Request timed out.",
            "Read 404 bytes before the stream closed",
            "stream disconnected before completion",
            "API Error: 418 {not json",
            "",
        ] {
            assert_eq!(error_label(message), None, "{message}");
        }
    }
}
