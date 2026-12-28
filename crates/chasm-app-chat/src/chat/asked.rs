//! What a question asks, in parts: the heading it goes by, and the detail
//! under it. An extension's confirmation sends both in one text, a title
//! over what it would do, often a tool call's arguments as JSON.

use chasm_model::{Question, Request, Resolution};
use serde_json::Value;

use super::rows;

/// A question's text as its card and its receipt show it.
#[derive(Debug, PartialEq)]
pub(super) struct Asked {
    /// Its first paragraph.
    pub heading: String,
    /// The paragraphs after it, if any.
    pub detail: Option<Detail>,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Detail {
    /// A JSON object with keys: arguments, a key and a value each.
    Fields(Value),
    Text(String),
}

/// As much of a value as a line says before it gives way to the next.
const VALUE_CHARS: usize = 32;
/// How long a detail's line may get and still say all of it.
const LINE_CHARS: usize = 96;

impl Asked {
    pub fn of(question: &str) -> Self {
        let text = question.trim();
        let (heading, rest) = blank_line(text).unwrap_or((text, ""));
        let rest = rest.trim();
        let detail = match serde_json::from_str::<Value>(rest) {
            _ if rest.is_empty() => None,
            Ok(value @ Value::Object(_)) if value.as_object().is_some_and(|m| !m.is_empty()) => {
                Some(Detail::Fields(value))
            }
            _ => Some(Detail::Text(rest.to_owned())),
        };
        Self {
            heading: heading.trim_end().to_owned(),
            detail,
        }
    }
}

/// `text` around its first blank line.
fn blank_line(text: &str) -> Option<(&str, &str)> {
    let mut at = 0;
    let mut lines = text.split_inclusive('\n');
    let first = lines.next()?;
    at += first.len();
    for line in lines {
        if line.trim().is_empty() {
            return Some((&text[..at], &text[at + line.len()..]));
        }
        at += line.len();
    }
    None
}

impl Detail {
    /// Its arguments as a card lists them, or its text.
    pub fn fields(&self) -> Result<Vec<(String, String)>, &str> {
        match self {
            Self::Fields(value) => Ok(rows::input_fields(value).unwrap_or_default()),
            Self::Text(text) => Err(text),
        }
    }

    /// One line of it: each argument as `key: value`, a long or nested
    /// value cut short, or the text's first line. With it, where each
    /// key is, to set them off from their values.
    pub fn line(&self) -> (String, Vec<std::ops::Range<usize>>) {
        let mut line = String::new();
        let mut keys = Vec::new();
        match self {
            Self::Text(text) => line.push_str(text.lines().next().unwrap_or_default().trim_end()),
            Self::Fields(value) => {
                for (key, value) in value.as_object().into_iter().flatten() {
                    if !line.is_empty() {
                        line.push_str(rows::DOT);
                    }
                    keys.push(line.len()..line.len() + key.len() + 1);
                    line.push_str(key);
                    line.push_str(": ");
                    line.push_str(&short(value));
                }
            }
        }
        (line, keys)
    }

    /// Whether [`Self::line`] leaves some of it out, or is too long to
    /// count on being read whole.
    pub fn folds(&self) -> bool {
        let cut = match self {
            Self::Text(text) => text.lines().count() > 1,
            Self::Fields(value) => (value.as_object().into_iter().flatten())
                .any(|(_, value)| short(value) != whole(value)),
        };
        cut || self.line().0.chars().count() > LINE_CHARS
    }
}

/// A value as a card shows it whole: a string as it is.
fn whole(value: &Value) -> String {
    rows::field_value(value, |s| s.trim_end().to_owned())
}

/// A value on a line: a string's first line, anything else as JSON, and
/// no more than [`VALUE_CHARS`] of either.
fn short(value: &Value) -> String {
    let whole = whole(value);
    let line = whole.lines().next().unwrap_or_default();
    let mut text: String = line.chars().take(VALUE_CHARS).collect();
    if text.len() < whole.len() {
        text.push('…');
    }
    text
}

/// How a question reads once its request is over.
#[derive(Debug, PartialEq)]
pub(super) struct Receipt {
    pub asked: Asked,
    /// What was picked, where the resolution says.
    pub answer: Option<String>,
    /// The answer turned the question down.
    pub declined: bool,
}

/// A receipt for each question of `req`; none for a request that asks
/// no question.
pub(super) fn receipts(req: &Request, resolution: Option<&Resolution>) -> Vec<Receipt> {
    let Request::Question { questions } = req else {
        return Vec::new();
    };
    let answers = match resolution {
        Some(Resolution::Answered { answers, .. }) => answers.as_slice(),
        _ => &[],
    };
    (questions.iter().enumerate())
        .map(|(n, question)| {
            let answer = answers.get(n).filter(|a| !a.is_empty()).cloned();
            Receipt {
                declined: answer.as_deref().is_some_and(|a| declines(question, a)),
                asked: Asked::of(&question.question),
                answer,
            }
        })
        .collect()
}

/// Whether `answer` turns down a question that offered only Yes and No,
/// as a confirmation does.
fn declines(question: &Question, answer: &str) -> bool {
    let offered: Vec<&str> = question.options.iter().map(|o| o.label.as_str()).collect();
    offered == ["Yes", "No"] && answer == "No"
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(detail: &str) -> Option<Detail> {
        Some(Detail::Text(detail.into()))
    }

    #[test]
    fn a_question_is_its_first_paragraph_over_the_rest() {
        let asked = |q: &str| {
            let a = Asked::of(q);
            (a.heading, a.detail)
        };
        assert_eq!(asked("Which colour?"), ("Which colour?".into(), None));
        assert_eq!(
            asked("Run this command?\n\necho chasm-guarded"),
            ("Run this command?".into(), text("echo chasm-guarded"))
        );
        // A heading may wrap; only a blank line ends it.
        assert_eq!(
            asked("Deploy to\nproduction?\r\n\r\nIt takes\n\nten minutes.\n"),
            (
                "Deploy to\nproduction?".into(),
                text("It takes\n\nten minutes.")
            )
        );
        assert_eq!(asked("Really?\n\n  \n"), ("Really?".into(), None));
        // An object with keys is arguments; other JSON is text.
        assert_eq!(
            asked(
                "Allow Fastmail create_upload_url?\n\n{\n  \"name\": \"a.pdf\",\n  \"size\": 51128\n}"
            ),
            (
                "Allow Fastmail create_upload_url?".into(),
                Some(Detail::Fields(json!({"name": "a.pdf", "size": 51128})))
            )
        );
        assert_eq!(asked("Send?\n\n{}"), ("Send?".into(), text("{}")));
        assert_eq!(asked("Send?\n\n[1, 2]"), ("Send?".into(), text("[1, 2]")));
        // JSON an extension cut short no longer parses.
        assert_eq!(
            asked("Send?\n\n{\n  \"to\": \"a… (truncated)"),
            ("Send?".into(), text("{\n  \"to\": \"a… (truncated)"))
        );
    }
}
