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
    use chasm_model::QuestionOption;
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

    #[test]
    fn a_detail_s_line_names_each_argument_and_folds_what_it_cuts() {
        let small = Detail::Fields(json!({"name": "2026-10_INV-025.pdf", "size": 51128}));
        let (line, keys) = small.line();
        assert_eq!(line, "name: 2026-10_INV-025.pdf · size: 51128");
        let keys: Vec<&str> = keys.into_iter().map(|r| &line[r]).collect();
        assert_eq!(keys, ["name:", "size:"]);
        assert!(!small.folds());
        assert_eq!(
            small.fields(),
            Ok(vec![
                ("name".into(), "2026-10_INV-025.pdf".into()),
                ("size".into(), "51128".into())
            ])
        );

        let large = Detail::Fields(json!({
            "body": "Hi Maya,\n\nThe invoice is attached.",
            "subject": "s".repeat(60),
            "to": [{"email": "maya@example.com"}],
        }));
        let subject = format!("{}…", "s".repeat(VALUE_CHARS));
        assert_eq!(
            large.line().0,
            format!(
                "body: Hi Maya,… · subject: {subject} · to: [{{\"email\":\"maya@example.com\"}}]"
            )
        );
        assert!(large.folds());
        // Every value fits, but not the line.
        let many = (0..12)
            .map(|n| (format!("key{n}"), json!("value")))
            .collect();
        assert!(Detail::Fields(Value::Object(many)).folds());

        let command = Detail::Text("echo chasm-guarded".into());
        assert_eq!(command.line(), ("echo chasm-guarded".into(), vec![]));
        assert!(!command.folds());
        assert_eq!(command.fields(), Err("echo chasm-guarded"));
        let script = Detail::Text("set -e\nmake".into());
        assert_eq!(script.line().0, "set -e");
        assert!(script.folds());
    }

    fn question(text: &str, options: &[&str]) -> Question {
        Question {
            id: None,
            question: text.into(),
            header: None,
            options: (options.iter())
                .map(|label| QuestionOption {
                    label: (*label).into(),
                    description: None,
                })
                .collect(),
            multi_select: false,
        }
    }

    #[test]
    fn a_receipt_says_what_was_picked_and_whether_it_declined() {
        let answered = |answers: &[&str]| Resolution::Answered {
            action: None,
            answers: answers.iter().map(|a| (*a).to_owned()).collect(),
        };
        let confirm = Request::Question {
            questions: vec![question("Send it?\n\nto: maya", &["Yes", "No"])],
        };
        let said = |req: &Request, how: Option<&Resolution>| -> Vec<(Option<String>, bool)> {
            (receipts(req, how).into_iter())
                .map(|r| (r.answer, r.declined))
                .collect()
        };
        assert_eq!(
            said(&confirm, Some(&answered(&["Yes"]))),
            [(Some("Yes".into()), false)]
        );
        assert_eq!(
            said(&confirm, Some(&answered(&["No"]))),
            [(Some("No".into()), true)]
        );
        // An answer that doesn't say, an open request and a denial.
        assert_eq!(said(&confirm, Some(&answered(&[]))), [(None, false)]);
        assert_eq!(said(&confirm, None), [(None, false)]);
        let denied = Resolution::Denied {
            action: None,
            message: None,
        };
        assert_eq!(said(&confirm, Some(&denied)), [(None, false)]);
        assert_eq!(
            receipts(&confirm, None)[0].asked,
            Asked {
                heading: "Send it?".into(),
                detail: text("to: maya")
            }
        );
        // No is only a refusal where Yes was the other choice.
        let form = Request::Question {
            questions: vec![
                question("Which colour?", &["Red", "Blue"]),
                question("Name it", &[]),
                question("Dairy?", &["No", "Some"]),
            ],
        };
        assert_eq!(
            said(&form, Some(&answered(&["Blue", "", "No"]))),
            [
                (Some("Blue".into()), false),
                (None, false),
                (Some("No".into()), false)
            ]
        );
        // The user's own words and several picks read as they were given.
        assert_eq!(
            said(
                &form,
                Some(&answered(&["Red, Blue", "Rex", "Some, oat milk"]))
            ),
            [
                (Some("Red, Blue".into()), false),
                (Some("Rex".into()), false),
                (Some("Some, oat milk".into()), false)
            ]
        );
        let approval = Request::Interactive {};
        assert!(receipts(&approval, None).is_empty());
    }

    use crate::chat::{
        find,
        tests::{ask_id, asked, live, mount_split, reply, serve_live, serve_timeline},
    };
    use chasm_model::{ItemBody, ItemStatus, OpenRequest};
    use gpui::{Modifiers, TestAppContext};

    const SMALL: &str = "{\n  \"name\": \"2026-10_INV-025.pdf\",\n  \"size\": 51128\n}";
    const LARGE: &str =
        "{\"body\": \"Hi Maya,\\n\\nThe invoice is attached.\", \"to\": [\"maya@example.com\"]}";

    fn confirmation(detail: &str) -> Request {
        Request::Question {
            questions: vec![question(
                &format!("Allow Fastmail send_email?\n\n{detail}"),
                &["Yes", "No"],
            )],
        }
    }

    /// A confirmation of `detail` answered Yes, as the transcript's only row.
    fn answered<'a>(cx: &'a mut TestAppContext, detail: &str) -> &'a mut gpui::VisualTestContext {
        let (_chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let mut row = reply(1, "", ItemStatus::Complete);
        row.item.body = ItemBody::Request {
            id: ask_id(),
            req: confirmation(detail),
            resolution: Some(Resolution::Answered {
                action: None,
                answers: vec!["Yes".into()],
            }),
        };
        serve_timeline(cx, 1, vec![row]);
        find::tests::frames(cx);
        cx
    }

    /// `req` answered with `answers`, as the transcript's only row.
    fn answered_with<'a>(
        cx: &'a mut TestAppContext,
        req: Request,
        answers: &[&str],
    ) -> &'a mut gpui::VisualTestContext {
        let (_chats, cx) = mount_split(cx);
        serve_live(cx, (1..=3).map(|n| (n, live(1, ""))).collect(), 0);
        let mut row = reply(1, "", ItemStatus::Complete);
        row.item.body = ItemBody::Request {
            id: ask_id(),
            req,
            resolution: Some(Resolution::Answered {
                action: None,
                answers: answers.iter().map(|a| (*a).to_owned()).collect(),
            }),
        };
        serve_timeline(cx, 1, vec![row]);
        find::tests::frames(cx);
        cx
    }

    #[gpui::test]
    fn an_answer_reads_under_its_question(cx: &mut TestAppContext) {
        let long = "Step 5/9: Should the markup overlay also open from the image viewer, \
            for images you already sent and images you are about to send, or only from \
            the composer where you attach them?";
        let req = Request::Question {
            questions: vec![question(long, &["Yes", "Not now"])],
        };
        let free = "Not now, but keep the idea around. ".repeat(12);
        let cx = answered_with(cx, req, &[&free]);
        let heading = cx.debug_bounds("asked-heading-0").expect("the question");
        let answer = cx.debug_bounds("asked-answer-0").expect("the answer");
        // The question keeps its own line; the answer starts where its
        // words do and wraps, but only so far.
        assert!(answer.top() >= heading.bottom(), "{answer:?} {heading:?}");
        assert_eq!(answer.left(), heading.left());
        let line = heading.size.height;
        assert!(answer.size.height > line * 1.5, "{answer:?}");
        assert!(answer.size.height < line * 3.5, "{answer:?}");
    }

    #[gpui::test]
    fn a_form_s_answers_each_read_under_their_question(cx: &mut TestAppContext) {
        let req = Request::Question {
            questions: vec![
                question("Which colour?", &["Red", "Blue"]),
                question("Name it", &[]),
                question("Dairy?", &["No", "Some"]),
            ],
        };
        let cx = answered_with(cx, req, &["Red, Blue", "", "Some"]);
        let mut bounds = |what: &'static str| cx.debug_bounds(what).expect(what);
        let (red, dairy) = (bounds("asked-answer-0"), bounds("asked-answer-2"));
        // Each question is over its answer, in the order asked; a blank
        // answer reads as skipped.
        assert!(bounds("asked-heading-0").bottom() <= red.top());
        assert!(red.bottom() <= bounds("asked-heading-1").top());
        assert!(bounds("asked-heading-1").bottom() <= bounds("asked-skipped-1").top());
        assert!(bounds("asked-skipped-1").bottom() <= bounds("asked-heading-2").top());
        assert!(bounds("asked-heading-2").bottom() <= dairy.top());
        assert!(cx.debug_bounds("asked-answer-1").is_none());
    }

    #[gpui::test]
    fn an_unanswered_question_s_row_says_answered(cx: &mut TestAppContext) {
        let req = Request::Question {
            questions: vec![question("Which colour?", &["Red", "Blue"])],
        };
        let cx = answered_with(cx, req, &[]);
        assert!(cx.debug_bounds("asked-answer-0").is_none());
        assert!(cx.debug_bounds("asked-skipped-0").is_none());
    }

    #[gpui::test]
    fn a_receipt_opens_the_detail_its_line_cuts(cx: &mut TestAppContext) {
        let cx = answered(cx, LARGE);
        assert!(cx.debug_bounds("request-detail").is_none());
        for shown in [true, false] {
            let at = cx.debug_bounds("request-details").unwrap().center();
            cx.simulate_click(at, Modifiers::none());
            find::tests::frames(cx);
            assert_eq!(cx.debug_bounds("request-detail").is_some(), shown);
        }
    }

    #[gpui::test]
    fn a_receipt_whose_line_says_it_all_has_nothing_to_open(cx: &mut TestAppContext) {
        let cx = answered(cx, SMALL);
        assert!(cx.debug_bounds("request-details").is_none());
    }

    #[gpui::test]
    fn an_open_confirmation_lists_its_arguments_under_its_heading(cx: &mut TestAppContext) {
        let open = |req| {
            let mut snapshot = live(1, "");
            snapshot.state.open_requests = vec![OpenRequest {
                id: ask_id(),
                req,
                opened_ms: 0,
            }];
            snapshot
        };
        let (_chat, cx) = asked(cx, open(confirmation(SMALL)));
        find::tests::frames(cx);
        let detail = cx.debug_bounds("question-detail").expect("the detail");
        let fields = cx.debug_bounds("approval-fields").expect("its arguments");
        assert!(detail.contains(&fields.center()));
        // The card's actions stay below it.
        let deny = cx.debug_bounds("deny-ask-1").expect("Deny");
        assert!(deny.top() >= detail.bottom());
    }

    #[gpui::test]
    fn an_open_question_without_detail_is_its_heading_and_options(cx: &mut TestAppContext) {
        let mut snapshot = live(1, "");
        snapshot.state.open_requests = vec![OpenRequest {
            id: ask_id(),
            req: Request::Question {
                questions: vec![question("Which colour?", &["Red", "Blue"])],
            },
            opened_ms: 0,
        }];
        let (_chat, cx) = asked(cx, snapshot);
        find::tests::frames(cx);
        assert!(cx.debug_bounds("question-detail").is_none());
        assert!(cx.debug_bounds("deny-ask-1").is_some());
    }
}
