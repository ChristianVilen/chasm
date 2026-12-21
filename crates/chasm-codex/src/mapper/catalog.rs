use super::*;

// The legacy speed "fast" and service tier "priority" name the same option.
pub(super) fn tier_id(id: &str) -> &str {
    match id.trim() {
        "" | "standard" => chasm_model::STANDARD,
        "fast" => "priority",
        other => other,
    }
}

pub(super) fn service_tiers(model: &Value) -> Vec<chasm_model::SpeedTier> {
    let mut tiers = Vec::<chasm_model::SpeedTier>::new();
    for row in ["serviceTiers", "additionalSpeedTiers"]
        .into_iter()
        .flat_map(|key| model[key].as_array().into_iter().flatten())
    {
        let Some(id) = row["id"].as_str().or_else(|| row.as_str()).map(tier_id) else {
            continue;
        };
        if id == chasm_model::STANDARD || tiers.iter().any(|t| t.id == id) {
            continue;
        }
        let name = row["name"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(match id {
                "priority" => "Fast",
                "ultrafast" => "Ultrafast",
                "flex" => "Flex",
                _ => id,
            });
        tiers.push(chasm_model::SpeedTier {
            id: id.into(),
            name: name.into(),
            description: row["description"].as_str().unwrap_or_default().into(),
        });
    }
    tiers
}

pub(super) fn speed(tier: String) -> CanonicalEvent {
    CanonicalEvent::Speed {
        report: chasm_model::SpeedReport {
            tier,
            ..Default::default()
        },
    }
}

/// The mode `settings`, a turn's parameters or an opened thread's, run
/// in. A thread opens in read-only `sandbox` for every mode that asks.
pub(super) fn approval_mode(settings: &Value) -> Option<AgentMode> {
    crate::launch::turn_mode(settings)
}

pub(super) fn report_approvals(mode: Option<AgentMode>, out: &mut Vec<CanonicalEvent>) {
    if let Some(mode) = mode {
        out.push(CanonicalEvent::Mode {
            mode: mode.as_str().to_owned(),
        });
    }
}

pub(super) fn report_speed(settings: &Value, out: &mut Vec<CanonicalEvent>) {
    if let Some(value) = settings.get("serviceTier") {
        out.push(speed(
            tier_id(value.as_str().unwrap_or(chasm_model::STANDARD)).into(),
        ));
    }
}

/// The models in `model/list`'s `data`, without the hidden ones.
pub fn model_list(data: &Value) -> Vec<ModelOption> {
    data.as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["hidden"] != true)
        .filter_map(|m| {
            let id = m["model"].as_str().or(m["id"].as_str())?;
            Some(ModelOption {
                description: None,
                resolved: None,
                id: id.to_owned(),
                name: m["displayName"]
                    .as_str()
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or(id)
                    .to_owned(),
                provider: None,
                efforts: m["supportedReasoningEfforts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|e| e["reasoningEffort"].as_str())
                    .map(str::to_owned)
                    .collect(),
                speeds: service_tiers(m),
                default: m["isDefault"] == true,
                default_effort: m["defaultReasoningEffort"]
                    .as_str()
                    .filter(|e| !e.is_empty())
                    .map(str::to_owned),
            })
        })
        .collect()
}
