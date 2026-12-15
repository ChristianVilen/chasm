//! agy's questions: `ask_question` arrives as a form elicitation, and its
//! answer is the form's content.
//!
//! agy 1.5.25 names the form's fields `q1`, `q2`, … in question order, each
//! with a `qN_other` free-text field, and gives each question's options the
//! values `"1"`, `"2"`, … in order:
//!
//! ```json
//! {"q1": {"type": "string", "title": "Red or blue?",
//!         "oneOf": [{"const": "1", "title": "Red"}, {"const": "2", "title": "Blue"}]},
//!  "q1_other": {"type": "string", "title": "Other"},
//!  "q2": {"type": "array", "title": "Pets?", "items": {"anyOf": [...]}}}
//! ```
//!
//! [`questions`] only accepts forms that follow that layout, with options
//! told apart by their labels, so [`content`] can answer one from its
//! questions alone.

use chasm_model::{Question, QuestionOption};
use serde_json::{Map, Value, json};

/// The questions of an `elicitation/create` request's params, or `None`
/// if it isn't a form of agy's questions.
pub fn questions(params: &Value) -> Option<Vec<Question>> {
    if params["mode"] != "form" {
        return None;
    }
    let props = params["requestedSchema"]["properties"].as_object()?;
    let mut questions = Vec::new();
    let mut fields = 0;
    while let Some(field) = props.get(&format!("q{}", questions.len() + 1)) {
        let n = questions.len() + 1;
        let (options, multi_select) = match field["type"].as_str()? {
            "string" => (field["oneOf"].as_array()?, false),
            "array" => (field["items"]["anyOf"].as_array()?, true),
            _ => return None,
        };
        let options = options
            .iter()
            .enumerate()
            .map(|(i, o)| {
                (o["const"].as_str()? == (i + 1).to_string()).then_some(())?;
                Some(QuestionOption {
                    label: o["title"].as_str()?.to_owned(),
                    description: None,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let labels: std::collections::HashSet<_> = options.iter().map(|o| &o.label).collect();
        if labels.len() != options.len() || props.get(&format!("q{n}_other"))?["type"] != "string" {
            return None;
        }
        questions.push(Question {
            id: None,
            question: field["title"].as_str()?.to_owned(),
            header: None,
            options,
            multi_select,
        });
        fields += 2;
    }
    // A field this layout doesn't account for would go unanswered.
    (!questions.is_empty() && fields == props.len()).then_some(questions)
}

/// One question's answer: the labels of the options chosen, and free text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    pub labels: Vec<String>,
    pub text: Option<String>,
}

/// The form content answering `questions`, as [`questions`] read them,
/// with `answers` in the same order. A label that isn't one of its
/// question's options is left out.
pub fn content(questions: &[Question], answers: &[Answer]) -> Map<String, Value> {
    let mut content = Map::new();
    for (i, (q, a)) in questions.iter().zip(answers).enumerate() {
        let key = format!("q{}", i + 1);
        let values: Vec<String> = q
            .options
            .iter()
            .enumerate()
            .filter(|(_, o)| a.labels.contains(&o.label))
            .map(|(ix, _)| (ix + 1).to_string())
            .collect();
        if q.multi_select {
            content.insert(key.clone(), json!(values));
        } else if let Some(value) = values.first() {
            content.insert(key.clone(), json!(value));
        }
        if let Some(text) = a.text.as_ref().filter(|t| !t.is_empty()) {
            content.insert(format!("{key}_other"), json!(text));
        }
    }
    content
}

/// What form `content` answers each of `questions` with, as [`content`]
/// writes it: the picked options' labels and the free text, joined by
/// `, `.
pub fn answers(questions: &[Question], content: &Value) -> Vec<String> {
    (questions.iter().enumerate())
        .map(|(i, q)| {
            let key = format!("q{}", i + 1);
            let label = |value: &Value| {
                let ix: usize = value.as_str()?.parse().ok()?;
                Some(q.options.get(ix.checked_sub(1)?)?.label.as_str())
            };
            let mut parts: Vec<&str> = match &content[&key] {
                Value::Array(values) => values.iter().filter_map(label).collect(),
                value => label(value).into_iter().collect(),
            };
            let text = content[format!("{key}_other")].as_str();
            parts.extend(text.filter(|t| !t.is_empty()));
            parts.join(", ")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The form recorded in `fixtures/question-form.ndjson`.
    fn recorded() -> Value {
        json!({"mode": "form", "message": "The agent has 2 questions.", "requestedSchema": {
            "type": "object", "properties": {
                "q1": {"type": "string", "title": "Do you prefer red or blue?",
                       "oneOf": [{"const": "1", "title": "Red"}, {"const": "2", "title": "Blue"}]},
                "q1_other": {"type": "string", "title": "Other"},
                "q2": {"type": "array", "title": "Which of these animals do you like?",
                       "items": {"anyOf": [{"const": "1", "title": "Cats"},
                                           {"const": "2", "title": "Dogs"},
                                           {"const": "3", "title": "Birds"}]}},
                "q2_other": {"type": "string", "title": "Other"}}}})
    }

    #[test]
    fn a_recorded_form_is_its_questions_and_answers_round_trip() {
        let qs = questions(&recorded()).unwrap();
        assert_eq!(qs.len(), 2);
        assert_eq!(qs[0].question, "Do you prefer red or blue?");
        assert!(!qs[0].multi_select);
        assert!(qs[1].multi_select);
        let labels: Vec<_> = qs[1].options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(labels, ["Cats", "Dogs", "Birds"]);
        let answers = [
            Answer {
                labels: vec!["Blue".into()],
                text: Some("green".into()),
            },
            Answer {
                labels: vec!["Cats".into(), "Birds".into(), "Fish".into()],
                text: None,
            },
        ];
        assert_eq!(
            Value::Object(content(&qs, &answers)),
            json!({"q1": "2", "q1_other": "green", "q2": ["1", "3"]})
        );
        // Free text alone leaves a single choice out.
        let text_only = [Answer {
            labels: vec![],
            text: Some("green".into()),
        }];
        assert_eq!(
            Value::Object(content(&qs[..1], &text_only)),
            json!({"q1_other": "green"})
        );
        // An answer reads back as the labels picked and the words typed.
        let content = json!({"q1": "2", "q1_other": "green", "q2": ["1", "3"]});
        assert_eq!(
            super::answers(&qs, &content),
            ["Blue, green", "Cats, Birds"]
        );
        let content = json!({"q1_other": "green", "q2": ["9"]});
        assert_eq!(super::answers(&qs, &content), ["green", ""]);
    }

    #[test]
    fn forms_in_another_layout_are_not_questions() {
        let mut values = recorded();
        values["requestedSchema"]["properties"]["q1"]["oneOf"][0]["const"] = json!("red");
        let mut extra = recorded();
        extra["requestedSchema"]["properties"]["note"] = json!({"type": "string"});
        let mut gap = recorded();
        gap["requestedSchema"]["properties"]
            .as_object_mut()
            .unwrap()
            .remove("q1");
        let mut url = recorded();
        url["mode"] = json!("url");
        let mut no_other = recorded();
        no_other["requestedSchema"]["properties"]
            .as_object_mut()
            .unwrap()
            .remove("q2_other");
        let mut twins = recorded();
        twins["requestedSchema"]["properties"]["q1"]["oneOf"][1]["title"] = json!("Red");
        for form in [
            values,
            extra,
            gap,
            url,
            no_other,
            twins,
            json!({"mode": "form"}),
        ] {
            assert_eq!(questions(&form), None, "{form}");
        }
    }
}
