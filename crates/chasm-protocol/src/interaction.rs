//! Run-private prompts. Only fetched by a client showing the open request.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub enum Decision {
    Inspect,
    Decline,
    Cancel,
    Open,
    Opened(crate::BrowserAuth),
    Allow,
    AllowSession,
    Submit(Value),
    Choose(String),
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Prompt {
    pub title: String,
    pub message: String,
    pub detail: Value,
    pub kind: Kind,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    Form(Vec<Field>),
    Browser,
    Permissions,
    Tool,
    Dialog(Vec<(String, String)>),
    Invalid,
}

impl std::fmt::Debug for Prompt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<private prompt>")
    }
}
impl std::fmt::Debug for Decision {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<private decision>")
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Field {
    pub key: String,
    pub title: String,
    pub description: String,
    pub required: bool,
    pub options: Vec<(Value, String)>,
    pub schema: Value,
}

pub fn fields(schema: &Value) -> Option<Vec<Field>> {
    if schema["type"] != "object" {
        return None;
    }
    let props = schema["properties"].as_object()?;
    let required = match schema.get("required") {
        None => vec![],
        Some(r) => r
            .as_array()?
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()?,
    };
    if required.iter().any(|k| !props.contains_key(*k)) {
        return None;
    }
    props
        .iter()
        .map(|(key, s)| {
            let options = match s["type"].as_str()? {
                "boolean" => vec![
                    (Value::Bool(true), "Yes".into()),
                    (Value::Bool(false), "No".into()),
                ],
                "string"
                    if s.get("format").is_none_or(|v| {
                        matches!(v.as_str(), Some("email" | "uri" | "date" | "date-time"))
                    }) =>
                {
                    choices(s)?
                }
                "array" => choices(&s["items"]).filter(|v| !v.is_empty())?,
                "integer" | "number" => vec![],
                _ => return None,
            };
            for (lo, hi) in [("minLength", "maxLength"), ("minItems", "maxItems")] {
                if [lo, hi]
                    .iter()
                    .any(|k| s.get(*k).is_some_and(|v| !v.is_u64()))
                    || s[lo].as_u64().unwrap_or(0) > s[hi].as_u64().unwrap_or(u64::MAX)
                {
                    return None;
                }
            }
            if s["minItems"].as_u64().unwrap_or(0) > options.len() as u64
                || ["minimum", "maximum"]
                    .iter()
                    .any(|k| s.get(*k).is_some_and(|v| !v.is_number()))
                || s.get("minimum")
                    .zip(s.get("maximum"))
                    .is_some_and(|(lo, hi)| {
                        !at_most(lo, hi)
                            || (s["type"] == "integer"
                                && lo.as_f64().unwrap().ceil() > hi.as_f64().unwrap().floor())
                    })
            {
                return None;
            }
            let field = Field {
                key: key.clone(),
                title: s["title"].as_str().unwrap_or(key).into(),
                description: s["description"].as_str().unwrap_or_default().into(),
                required: required.contains(&key.as_str()),
                options,
                schema: s.clone(),
            };
            let mut seen = std::collections::BTreeSet::new();
            if field
                .options
                .iter()
                .any(|(v, _)| v.as_str().is_some_and(|s| !seen.insert(s)))
                || (s["type"] == "string"
                    && !field.options.is_empty()
                    && !field.options.iter().any(|(v, _)| field.valid(v)))
            {
                return None;
            }
            if let Some(default) = s.get("default")
                && !field.valid(default)
            {
                return None;
            }
            Some(field)
        })
        .collect()
}

fn choices(schema: &Value) -> Option<Vec<(Value, String)>> {
    if let Some(values) = schema.get("enum") {
        return values
            .as_array()?
            .iter()
            .enumerate()
            .map(|(i, v)| {
                Some((
                    v.clone(),
                    schema["enumNames"][i]
                        .as_str()
                        .unwrap_or(v.as_str()?)
                        .into(),
                ))
            })
            .collect::<Option<Vec<_>>>()
            .filter(|v| !v.is_empty());
    }
    if let Some(options) = schema.get("oneOf").or_else(|| schema.get("anyOf")) {
        return options
            .as_array()?
            .iter()
            .map(|v| {
                let value = v["const"].as_str()?;
                Some((
                    v["const"].clone(),
                    v["title"].as_str().unwrap_or(value).into(),
                ))
            })
            .collect::<Option<Vec<_>>>()
            .filter(|v| !v.is_empty());
    }
    Some(vec![])
}

fn at_most(a: &Value, b: &Value) -> bool {
    let integer = |v: &Value| {
        v.as_i64()
            .map(i128::from)
            .or_else(|| v.as_u64().map(i128::from))
    };
    match (integer(a), integer(b)) {
        (Some(a), Some(b)) => a <= b,
        _ => a.as_f64().zip(b.as_f64()).is_some_and(|(a, b)| a <= b),
    }
}

impl Field {
    pub fn valid(&self, value: &Value) -> bool {
        let s = &self.schema;
        let allowed = |v: &Value| self.options.iter().any(|(o, _)| o == v);
        let length = |n: usize, min: &str, max: &str| {
            s[min].as_u64().unwrap_or(0) <= n as u64
                && n as u64 <= s[max].as_u64().unwrap_or(u64::MAX)
        };
        match s["type"].as_str() {
            Some("array") => value.as_array().is_some_and(|vs| {
                length(vs.len(), "minItems", "maxItems")
                    && vs
                        .iter()
                        .enumerate()
                        .all(|(i, v)| allowed(v) && !vs[..i].contains(v))
            }),
            Some("string") => value.as_str().is_some_and(|v| {
                length(v.chars().count(), "minLength", "maxLength")
                    && (self.options.is_empty() || allowed(value))
                    && match s["format"].as_str() {
                        None => true,
                        Some("email") => v.split_once('@').is_some_and(|(a, b)| {
                            !a.is_empty()
                                && !b.is_empty()
                                && !b.contains('@')
                                && !v.contains(char::is_whitespace)
                        }),
                        Some("uri") => url::Url::parse(v).is_ok(),
                        Some("date") => chrono::NaiveDate::parse_from_str(v, "%Y-%m-%d").is_ok(),
                        Some("date-time") => chrono::DateTime::parse_from_rfc3339(v).is_ok(),
                        _ => false,
                    }
            }),
            Some("boolean") => value.is_boolean(),
            Some("integer" | "number") => {
                value.is_number()
                    && (s["type"] != "integer" || value.is_i64() || value.is_u64())
                    && s.get("minimum").is_none_or(|min| at_most(min, value))
                    && s.get("maximum").is_none_or(|max| at_most(value, max))
            }
            _ => false,
        }
    }
}

pub fn valid(fields: &[Field], content: &Value) -> bool {
    content.as_object().is_some_and(|obj| {
        obj.keys().all(|k| fields.iter().any(|f| f.key == *k))
            && fields
                .iter()
                .all(|f| obj.get(&f.key).map_or(!f.required, |v| f.valid(v)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn contradictory_bounds_are_not_offered() {
        for field in [
            json!({"type":"integer","minimum":"5"}),
            json!({"type":"number","minimum":10,"maximum":5}),
            json!({"type":"string","minLength":6,"maxLength":5}),
            json!({"type":"array","minItems":2,"items":{"enum":["x"]}}),
        ] {
            assert!(fields(&json!({"type":"object","properties":{"a":field}})).is_none());
        }
    }

    #[test]
    fn impossible_choices_are_not_offered() {
        let impossible = [
            json!({"type":"array","minItems":2,"items":{"enum":["x","x"]}}),
            json!({"type":"string","enum":["ok"],"minLength":5}),
        ];
        assert_eq!(
            impossible.map(|field| fields(
                &json!({"type":"object","properties":{"a":field},"required":["a"]})
            )
            .is_none()),
            [true, true]
        );
    }

    #[test]
    fn integer_bounds_do_not_round() {
        let form=fields(&json!({"type":"object","properties":{"n":{"type":"integer","maximum":9007199254740992_u64}}})).unwrap();
        assert!(!form[0].valid(&json!(9007199254740993_u64)));
    }

    #[test]
    fn unsupported_formats_do_not_offer_an_unsubmittable_form() {
        assert!(
            fields(&json!({"type":"object","properties":{"x":{"type":"string","format":"uuid"}}}))
                .is_none()
        );
    }

    #[test]
    fn typed_form_rejects_missing_extra_and_unoffered_answers() {
        let form=fields(&json!({"type":"object","required":["n","tags"],"properties":{
            "n":{"type":"integer","minimum":1},"tags":{"type":"array","minItems":1,"items":{"anyOf":[{"const":"x","title":"X"}]}},
            "ok":{"type":"boolean","default":false},"color":{"type":"string","enum":["red","blue"]}}})).unwrap();
        assert!(valid(&form, &json!({"n":1,"tags":["x"],"ok":false})));
        for bad in [
            json!({"tags":["x"]}),
            json!({"n":0,"tags":["x"]}),
            json!({"n":1,"tags":["X"]}),
            json!({"n":1,"tags":["x"],"grant":true}),
            json!({"n":"1","tags":["x"]}),
            json!({"n":1,"tags":["x"],"color":"pink"}),
        ] {
            assert!(!valid(&form, &bad));
        }
    }
}
