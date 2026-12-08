//! Wire helpers only the scenario tests use: they speak to `fake-claude` as
//! the daemon would, without the daemon's types.

pub mod framing;

use serde_json::{Value, json};

/// `value` as one stdin line.
fn line(value: Value) -> String {
    let mut line = value.to_string();
    line.push('\n');
    line
}

/// What a process reported at `initialize`. The response also holds
/// account details, which are dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Init {
    pub models: Vec<ModelInfo>,
}

/// A model `set_model` accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    /// What `set_model` and `--model` take, such as `sonnet`.
    pub value: String,
    /// The model id it currently stands for.
    pub resolved_model: Option<String>,
    pub display_name: String,
    pub description: String,
    /// The efforts `--effort` and `set_effort` take for the model
    /// (`supportedEffortLevels`), lowest first; empty when it has none.
    pub effort_levels: Vec<String>,
}

impl Init {
    /// Parses the `response` of a successful `initialize` control response.
    pub fn parse(response: &Value) -> Self {
        let text = |v: &Value, key| v[key].as_str().map(str::to_owned);
        let models = response["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|model| {
                let value = text(model, "value")?;
                Some(ModelInfo {
                    resolved_model: text(model, "resolvedModel"),
                    display_name: text(model, "displayName").unwrap_or_else(|| value.clone()),
                    description: text(model, "description").unwrap_or_default(),
                    effort_levels: model["supportedEffortLevels"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|level| level.as_str().map(str::to_owned))
                        .collect(),
                    value,
                })
            })
            .collect();
        Self { models }
    }
}

/// A control request `request` named `id`.
pub fn control_request(id: &str, request: Value) -> String {
    line(json!({"type": "control_request", "request_id": id, "request": request}))
}

/// A successful control response to request `id`.
pub fn control_success(id: &str, response: Value) -> String {
    line(json!({
        "type": "control_response",
        "response": {"subtype": "success", "request_id": id, "response": response},
    }))
}

/// The answer to a `can_use_tool` request that lets the call run with
/// `input`.
pub fn permission_allow(input: Value) -> Value {
    json!({"behavior": "allow", "updatedInput": input})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_keeps_models_only() {
        let response = json!({
            "account": {"email": "someone@example.com"},
            "models": [
                {"value": "sonnet", "resolvedModel": "claude-sonnet-5-5",
                 "displayName": "Sonnet 5.5", "description": "Efficient",
                 "supportsEffort": true, "supportedEffortLevels": ["low", "high"]},
                {"value": "claude-x"},
                {"displayName": "no value"},
            ],
        });
        let init = Init::parse(&response);
        assert_eq!(
            init.models,
            [
                ModelInfo {
                    value: "sonnet".into(),
                    resolved_model: Some("claude-sonnet-5-5".into()),
                    display_name: "Sonnet 5.5".into(),
                    description: "Efficient".into(),
                    effort_levels: vec!["low".into(), "high".into()],
                },
                ModelInfo {
                    value: "claude-x".into(),
                    resolved_model: None,
                    display_name: "claude-x".into(),
                    description: String::new(),
                    effort_levels: vec![],
                },
            ]
        );
        assert!(!format!("{init:?}").contains("someone"));
    }
}
