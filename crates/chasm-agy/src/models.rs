//! agy's models as chasm lists them: one per model, with its thinking
//! levels as efforts.
//!
//! agy lists every thinking level of a model as a model of its own
//! (`agy models`, and `models.availableModels` in ACP): ID
//! `gemini-4-neon-medium`, name "Gemini 4 Neon (Medium)". Its session
//! takes the model and the level apart, as its `model` and
//! `thought_level` config options: `gemini-4-neon` and `medium`. A model
//! without levels, such as `gemini-pro-orchestrator-neon`, "Orchestrator
//! (Neon)", is listed once and takes no `thought_level`.

use chasm_model::ModelOption;
use serde_json::Value;

/// agy's thinking levels, lowest first, as its `--effort` names them.
const LEVELS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

fn rank(level: &str) -> usize {
    LEVELS
        .iter()
        .position(|l| *l == level)
        .unwrap_or(LEVELS.len())
}

/// A listed model's name without its thinking level, and the level:
/// "Gemini 4 Neon (Medium)" is "Gemini 4 Neon" at `medium`. Any other
/// name is a model's own, such as "Orchestrator (Neon)".
pub fn split_name(name: &str) -> (&str, Option<String>) {
    let level = name
        .strip_suffix(')')
        .and_then(|n| n.rsplit_once(" ("))
        .map(|(base, level)| (base, level.to_lowercase()))
        .filter(|(base, level)| !base.trim().is_empty() && LEVELS.contains(&level.as_str()));
    match level {
        Some((base, level)) => (base, Some(level)),
        None => (name, None),
    }
}

/// The model a listed variant `id` named `name` is of, its name, and its
/// thinking level: a variant's ID is its model's and its level's, and its
/// name says the same level.
pub fn split(id: &str, name: &str) -> (String, String, Option<String>) {
    let (base_name, level) = split_name(name);
    match level {
        Some(level) => match id.strip_suffix(&format!("-{level}")) {
            Some(base) if !base.is_empty() => (base.to_owned(), base_name.to_owned(), Some(level)),
            _ => (id.to_owned(), name.to_owned(), None),
        },
        None => (id.to_owned(), name.to_owned(), None),
    }
}

/// The models of agy's listed variants (ID, name), in the order the list
/// first names each, with their levels as efforts, lowest first.
pub fn group<'a>(variants: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<ModelOption> {
    let mut models: Vec<ModelOption> = Vec::new();
    for (id, name) in variants {
        if id.trim().is_empty() {
            continue;
        }
        let name = if name.trim().is_empty() { id } else { name };
        let (base, base_name, level) = split(id, name);
        let ix = match models.iter().position(|m| m.id == base) {
            Some(ix) => ix,
            None => {
                models.push(ModelOption {
                    description: None,
                    resolved: None,
                    id: base,
                    name: base_name,
                    provider: None,
                    efforts: Vec::new(),
                    default: false,
                    default_effort: None,
                    speeds: Vec::new(),
                });
                models.len() - 1
            }
        };
        let efforts = &mut models[ix].efforts;
        if let Some(level) = level.filter(|l| !efforts.contains(l)) {
            efforts.push(level);
            efforts.sort_by_key(|l| rank(l));
        }
    }
    models
}

/// The models of ACP's `models.availableModels`.
pub fn from_acp(available: &Value) -> Vec<ModelOption> {
    group(
        available
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| Some((m["modelId"].as_str()?, m["name"].as_str().unwrap_or("")))),
    )
}

/// The variant `agy models` prints on `line`: its ID and name, tab
/// apart. Its other lines, such as "Fetching available models...", name
/// none.
pub fn parse_line(line: &str) -> Option<(&str, &str)> {
    let (id, name) = line.trim_end_matches(['\r', '\n']).split_once('\t')?;
    let id = id.trim();
    (!id.is_empty() && !id.contains(char::is_whitespace)).then_some((id, name.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn option(id: &str, name: &str, efforts: &[&str]) -> ModelOption {
        ModelOption {
            description: None,
            resolved: None,
            id: id.into(),
            name: name.into(),
            provider: None,
            efforts: efforts.iter().map(|e| (*e).into()).collect(),
            default: false,
            default_effort: None,
            speeds: Vec::new(),
        }
    }

    /// `agy models` of agy 1.5.27.
    const LISTED: &str = "Fetching available models...
gemini-4-neon-high\tGemini 4 Neon (High)
gemini-4-neon-xhigh\tGemini 4 Neon (XHigh)
gemini-4-neon-medium\tGemini 4 Neon (Medium)
gemini-4-neon-low\tGemini 4 Neon (Low)
gemini-4-carbon-medium\tGemini 4 Carbon (Medium)
gemini-4-carbon-high\tGemini 4 Carbon (High)
gemini-4-carbon-low\tGemini 4 Carbon (Low)
gemini-pro-orchestrator-neon\tOrchestrator (Neon)
gemini-pro-orchestrator\tOrchestrator (Carbon)
claude-opus-5-5-low\tClaude Opus 5.5 (Low)
claude-opus-5-5-high\tClaude Opus 5.5 (High)
";

    #[test]
    fn variants_are_one_model_with_its_levels_as_efforts() {
        let models = group(LISTED.lines().filter_map(parse_line));
        assert_eq!(
            models,
            vec![
                option(
                    "gemini-4-neon",
                    "Gemini 4 Neon",
                    &["low", "medium", "high", "xhigh"]
                ),
                option(
                    "gemini-4-carbon",
                    "Gemini 4 Carbon",
                    &["low", "medium", "high"]
                ),
                option("gemini-pro-orchestrator-neon", "Orchestrator (Neon)", &[]),
                option("gemini-pro-orchestrator", "Orchestrator (Carbon)", &[]),
                option("claude-opus-5-5", "Claude Opus 5.5", &["low", "high"]),
            ]
        );
    }

    #[test]
    fn a_level_needs_both_the_id_and_the_name_to_say_it() {
        assert_eq!(
            split("gemini-4-neon-medium", "Gemini 4 Neon (Medium)"),
            (
                "gemini-4-neon".into(),
                "Gemini 4 Neon".into(),
                Some("medium".into())
            )
        );
        // A name in parentheses that isn't a level.
        assert_eq!(
            split("gemini-pro-orchestrator-neon", "Orchestrator (Neon)"),
            (
                "gemini-pro-orchestrator-neon".into(),
                "Orchestrator (Neon)".into(),
                None
            )
        );
        // The ID doesn't end in the name's level.
        assert_eq!(
            split("some-model", "Some Model (High)"),
            ("some-model".into(), "Some Model (High)".into(), None)
        );
        assert_eq!(
            split_name("Gemini 4 Neon (XHigh)"),
            ("Gemini 4 Neon", Some("xhigh".into()))
        );
        assert_eq!(split_name("Gemini 4 Neon"), ("Gemini 4 Neon", None));
        assert_eq!(split_name(" (High)"), (" (High)", None));
    }

    #[test]
    fn acp_lists_the_same_models() {
        let available = serde_json::json!([
            {"modelId": "gemini-4-hydrogen-high", "name": "Gemini 4 Hydrogen (High)"},
            {"modelId": "gemini-4-hydrogen-low", "name": "Gemini 4 Hydrogen (Low)"},
            {"modelId": "gemini-pro-orchestrator", "name": "Orchestrator (Carbon)"},
            {"name": "no ID"},
        ]);
        assert_eq!(
            from_acp(&available),
            vec![
                option("gemini-4-hydrogen", "Gemini 4 Hydrogen", &["low", "high"]),
                option("gemini-pro-orchestrator", "Orchestrator (Carbon)", &[]),
            ]
        );
    }

    /// What the grouping makes of a real `session/new` is what agy's own
    /// `model` option offers, and the current model's levels are its
    /// `thought_level` option's.
    #[test]
    fn grouping_agrees_with_agys_config_options() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/resume-1.ndjson");
        let text = std::fs::read_to_string(path).unwrap();
        let result = text
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .find_map(|l| {
                let r = &l["msg"]["result"];
                r["models"].is_object().then(|| r.clone())
            })
            .unwrap();
        let options = |id: &str| -> Vec<String> {
            let option = (result["configOptions"].as_array().unwrap().iter())
                .find(|o| o["id"] == id)
                .unwrap();
            (option["options"].as_array().unwrap().iter())
                .map(|o| o["value"].as_str().unwrap().to_owned())
                .collect()
        };
        let models = from_acp(&result["models"]["availableModels"]);
        let ids: Vec<_> = models.iter().map(|m| m.id.clone()).collect();
        assert_eq!(ids, options("model"));
        let current = result["configOptions"][0]["currentValue"].as_str().unwrap();
        let current = models.iter().find(|m| m.id == current).unwrap();
        assert_eq!(current.efforts, options("thought_level"));
    }

    #[test]
    fn only_tab_separated_lines_name_a_model() {
        assert_eq!(parse_line("Fetching available models..."), None);
        assert_eq!(parse_line("\tNo ID"), None);
        assert_eq!(
            parse_line("gemini-4-neon-low\tGemini 4 Neon (Low)\n"),
            Some(("gemini-4-neon-low", "Gemini 4 Neon (Low)"))
        );
    }
}
