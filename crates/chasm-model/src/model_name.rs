//! Checking the models a session can start on, and models' names as
//! people say them: the vendor dropped and the version kept, as t3code and
//! Orca show them ("Opus 5.5", not `claude-opus-5-5` or "Claude Opus 5.5").

use crate::Harness;

impl Harness {
    /// Whether `model` can be what a session of this harness starts on: a
    /// name of the form it takes, which the list its agent reports, once
    /// read, decides ([`check_listed`](Self::check_listed)).
    pub fn check_model(self, model: &str) -> Result<(), String> {
        let named = match self {
            // `<provider>/<model ID>`, as Pi's `set_model` takes it.
            Self::Pi | Self::OpenCode => model
                .split_once('/')
                .is_some_and(|(provider, id)| !provider.trim().is_empty() && !id.trim().is_empty()),
            _ => !model.trim().is_empty(),
        };
        match named {
            true => Ok(()),
            false => Err(format!(
                "{model:?} isn't a model name {self} takes{}",
                if matches!(self, Self::Pi | Self::OpenCode) {
                    "; use <provider>/<model>"
                } else {
                    ""
                }
            )),
        }
    }

    /// Whether `effort` can be what a session of this harness starts at:
    /// one of its [`efforts`](Self::efforts); for a harness whose models
    /// each have their own (Codex's), any name, which the model's list,
    /// once read, decides.
    pub fn check_effort(self, effort: &str) -> Result<(), String> {
        let efforts = self.efforts();
        if efforts.is_empty() {
            if !self.caps().reported_models {
                return Err(format!("{self} has no choice of effort"));
            }
            return match effort.trim().is_empty() {
                false => Ok(()),
                true => Err(format!("{effort:?} isn't an effort {self} takes")),
            };
        }
        if efforts.contains(&effort) {
            return Ok(());
        }
        Err(format!(
            "unknown effort {effort:?} for {self}; one of {}",
            efforts.join(", ")
        ))
    }

    /// Whether `model` and `effort` are what a session of this harness can
    /// start on, by the models its agent lists ([`ModelOption`]s, as read
    /// for the composer's picker): `model` one of them, and `effort` one
    /// its model offers, that model being `model`, else `default` (what
    /// the agent's settings start on), else the one the agent marks its
    /// default. A model listing no efforts leaves the effort to
    /// [`check_effort`](Self::check_effort). For a harness that lists its
    /// models ([`reported_models`](crate::HarnessCaps::reported_models)),
    /// on top of `check_model` and `check_effort`. An empty list, models
    /// not known, passes anything.
    pub fn check_listed(
        self,
        models: &[crate::ModelOption],
        model: Option<&str>,
        effort: Option<&str>,
        default: Option<&str>,
    ) -> Result<(), String> {
        if models.is_empty() {
            return Ok(());
        }
        let found = match model {
            Some(model) => Some(crate::ModelOption::find(models, model).ok_or_else(|| {
                format!(
                    "unknown model {model:?} for {self}; one of {}",
                    choices(models.iter().map(|m| m.id.as_str()))
                )
            })?),
            None => default
                .and_then(|d| crate::ModelOption::find(models, d))
                .or_else(|| models.iter().find(|m| m.default)),
        };
        if let (Some(effort), Some(found)) = (effort, found)
            && !found.efforts.is_empty()
            && !found.efforts.iter().any(|e| e == effort)
        {
            return Err(format!(
                "unknown effort {effort:?} for {self} on {}; one of {}",
                found.id,
                choices(found.efforts.iter().map(String::as_str))
            ));
        }
        Ok(())
    }
}

/// The names agents gave their aliases in the models they listed, by
/// alias ([`learn_model_names`]).
static ALIAS_NAMES: std::sync::RwLock<Vec<(String, String)>> = std::sync::RwLock::new(Vec::new());

/// Keeps the names `models` give the aliases among them, such as Claude
/// Code's "Opus 5.5" for `opus`, for [`model_short_name`] to name an alias
/// by where no list is at hand, as a subagent's model or a chosen one in
/// a session's row. An alias is a model that
/// [`resolves`](crate::ModelOption::resolved) to another ID. A later list
/// names an alias over an earlier one.
pub fn learn_model_names(models: &[crate::ModelOption]) {
    let aliases = models
        .iter()
        .filter(|m| m.resolved.as_deref().is_some_and(|r| r != m.id) && !m.name.is_empty());
    let mut known = ALIAS_NAMES.write().unwrap_or_else(|e| e.into_inner());
    for m in aliases {
        match known.iter_mut().find(|(id, _)| *id == m.id) {
            Some((_, name)) if *name == m.name => {}
            Some((_, name)) => *name = m.name.clone(),
            None => known.push((m.id.clone(), m.name.clone())),
        }
    }
}

/// The name an agent last gave alias `model`, if one did.
fn learned_name(model: &str) -> Option<String> {
    let known = ALIAS_NAMES.read().unwrap_or_else(|e| e.into_inner());
    known
        .iter()
        .find(|(id, _)| id == model)
        .map(|(_, n)| n.clone())
}

/// The most choices an error lists.
const MAX_CHOICES: usize = 40;

/// `ids` comma apart, the first [`MAX_CHOICES`] of them, and how many
/// more there are.
fn choices<'a>(ids: impl ExactSizeIterator<Item = &'a str>) -> String {
    let more = ids.len().saturating_sub(MAX_CHOICES);
    let mut out = ids.take(MAX_CHOICES).collect::<Vec<_>>().join(", ");
    if more > 0 {
        out += &format!(", and {more} more");
    }
    out
}

/// `model` as people say it. An alias is named as its agent last listed
/// it ([`learn_model_names`]); a Claude model ID such as
/// `claude-opus-5-5` is `Opus 5.5`, with a dated
/// snapshot's date left out and a `[1m]` window kept as `1M`, and so is
/// one in a cloud provider's or gateway's form ([`canonical_model_id`]);
/// a listed
/// name loses a `Vendor: ` prefix and a `Claude ` family where what is
/// left still names a model ("Claude Opus 5.5 (High)" is
/// "Opus 5.5 (High)"). Anything else shows as it is, such as agy's
/// "Gemini 4 Neon (High)".
pub fn model_short_name(model: &str) -> String {
    if let Some(name) = learned_name(model) {
        return name;
    }
    if let Some(name) = claude_id_name(model) {
        return name;
    }
    let unprefixed = strip_vendor(model);
    match unprefixed.strip_prefix("Claude ").map(str::trim) {
        Some(rest) if names_model(rest) => rest.to_owned(),
        _ if names_model(unprefixed) => unprefixed.to_owned(),
        _ => model.to_owned(),
    }
}

/// Regions a cloud provider's cross-region model IDs start with, as
/// `us.anthropic.claude-…` on Bedrock.
const REGIONS: &[&str] = &["us", "eu", "apac", "au", "jp", "ca", "global"];

/// `id` as Anthropic names the model, from the form a cloud provider or
/// gateway gives it: without a `[region.]anthropic.` (Bedrock) or
/// `anthropic/` prefix, a `-vN:M` version (Bedrock) or an `@date`
/// snapshot (Vertex); a `[1m]` window tag is kept. Any other `id` is
/// returned as it is. For looking a model up and naming it; the agent
/// is still given the ID it knows.
pub fn canonical_model_id(id: &str) -> std::borrow::Cow<'_, str> {
    let (base, tag) = id.find('[').map_or((id, ""), |i| id.split_at(i));
    let mut rest = base;
    if let Some((region, after)) = rest.split_once('.')
        && REGIONS.contains(&region)
        && after.starts_with("anthropic.")
    {
        rest = after;
    }
    rest = (rest.strip_prefix("anthropic."))
        .or_else(|| rest.strip_prefix("anthropic/"))
        .unwrap_or(rest);
    if let Some((model, date)) = rest.split_once('@')
        && !date.is_empty()
        && date.bytes().all(|b| b.is_ascii_digit())
    {
        rest = model;
    }
    if let Some((model, version)) = rest.rsplit_once("-v")
        && let Some((major, minor)) = version.split_once(':')
        && [major, minor]
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        rest = model;
    }
    if rest.len() == base.len() || !rest.starts_with("claude-") {
        return id.into();
    }
    format!("{rest}{tag}").into()
}

/// The Claude Code alias of a Claude model ID's family, such as `opus`
/// for `claude-opus-5-5` or `us.anthropic.claude-opus-5-5-v1:0`, if `id`
/// is one: what continues a conversation on the family's latest model.
pub fn claude_alias(id: &str) -> Option<String> {
    claude_id_name(id)?;
    let id = canonical_model_id(id);
    let base = id.split_once('[').map_or(&*id, |(base, _)| base);
    Some(base.strip_prefix("claude-")?.split('-').next()?.to_owned())
}

/// A Claude model ID's name, if `id` is one.
fn claude_id_name(id: &str) -> Option<String> {
    let id = &*canonical_model_id(id);
    let (base, window) = match id.split_once('[') {
        Some((base, tag)) => (
            base,
            Some(tag.trim_end_matches(']').to_uppercase()).filter(|w| !w.is_empty()),
        ),
        None => (id, None),
    };
    let rest = base.strip_prefix("claude-")?;
    let mut parts: Vec<&str> = rest.split('-').collect();
    if parts
        .last()
        .is_some_and(|p| p.len() == 8 && p.bytes().all(|b| b.is_ascii_digit()))
    {
        parts.pop();
    }
    let (family, version) = parts.split_first()?;
    let numeric = |p: &&str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    if version.is_empty()
        || !version.iter().all(numeric)
        || !family.bytes().all(|b| b.is_ascii_alphabetic())
    {
        return None;
    }
    let mut chars = family.chars();
    let first = chars.next()?.to_uppercase();
    let name = format!("{first}{} {}", chars.as_str(), version.join("."));
    Some(match window {
        Some(window) => format!("{name} {window}"),
        None => name,
    })
}

/// `name` without a leading `Vendor: ` (a capitalised word or few, up to
/// 25 characters, then a colon and a space).
fn strip_vendor(name: &str) -> &str {
    let Some((vendor, rest)) = name.split_once(": ") else {
        return name;
    };
    let ok = vendor.len() <= 25
        && vendor.starts_with(|c: char| c.is_ascii_uppercase())
        && vendor
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '&' | '-' | ' '))
        && rest.starts_with(|c: char| !c.is_whitespace());
    if ok { rest } else { name }
}

/// Words that tell a variant within a family apart rather than name a
/// model: "Pro" alone doesn't say whose.
const VARIANT_WORDS: &[&str] = &[
    "pro",
    "flash",
    "mini",
    "max",
    "lite",
    "nano",
    "ultra",
    "plus",
    "fast",
    "turbo",
    "preview",
    "latest",
    "thinking",
    "reasoning",
    "build",
    "code",
    "image",
    "vision",
    "audio",
    "live",
    "custom",
    "tools",
    "exp",
    "experimental",
    "chat",
    "tts",
    "stt",
    "non",
    "transcribe",
];

/// Whether `text` names a model: it has a word, outside parentheses, that
/// is neither a version nor a variant.
fn names_model(text: &str) -> bool {
    let mut outside = String::new();
    let mut depth = 0usize;
    for c in text.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => outside.push(c),
            _ => outside.push(' '),
        }
    }
    outside
        .split(|c: char| c.is_whitespace() || c == '-')
        .filter(|w| !w.is_empty() && !is_version(w))
        .any(|w| !VARIANT_WORDS.contains(&w.to_lowercase().as_str()))
}

/// `5`, `4.5`, `v2`, `3.5b`.
fn is_version(word: &str) -> bool {
    let word = word.strip_prefix(['v', 'V']).unwrap_or(word);
    let word = match word.char_indices().last() {
        Some((i, c)) if c.is_ascii_alphabetic() => &word[..i],
        _ => word,
    };
    !word.is_empty()
        && word
            .split('.')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_and_gateway_ids_name_the_model() {
        let canon = |id| canonical_model_id(id).into_owned();
        assert_eq!(canon("anthropic.claude-opus-5-5"), "claude-opus-5-5");
        assert_eq!(canon("us.anthropic.claude-opus-5-5"), "claude-opus-5-5");
        assert_eq!(canon("eu.anthropic.claude-sonnet-5-5"), "claude-sonnet-5-5");
        assert_eq!(
            canon("global.anthropic.claude-haiku-5-5"),
            "claude-haiku-5-5"
        );
        assert_eq!(
            canon("anthropic.claude-opus-5-5-20261101-v1:0"),
            "claude-opus-5-5-20261101"
        );
        assert_eq!(canon("claude-opus-5-5@20261101"), "claude-opus-5-5");
        assert_eq!(canon("anthropic/claude-opus-5-5"), "claude-opus-5-5");
        assert_eq!(
            canon("us.anthropic.claude-opus-5-5-v1:0[1m]"),
            "claude-opus-5-5[1m]"
        );
        // Anything else is left as it is.
        for id in [
            "claude-opus-5-5",
            "opus",
            "gpt-6.2-sol",
            "anthropic.titan-text-v1:0",
            "xx.anthropic.claude-opus-5-5",
            "Gemini 4 Neon (High)",
        ] {
            assert_eq!(canon(id), id);
        }
        assert_eq!(model_short_name("anthropic.claude-opus-5-5"), "Opus 5.5");
        assert_eq!(
            model_short_name("us.anthropic.claude-opus-5-5-20261101-v1:0"),
            "Opus 5.5"
        );
        assert_eq!(model_short_name("claude-sonnet-5-5@20261101"), "Sonnet 5.5");
        let alias = |id| claude_alias(id);
        assert_eq!(alias("anthropic.claude-opus-5-5").as_deref(), Some("opus"));
        assert_eq!(
            alias("eu.anthropic.claude-haiku-5-5-v1:0").as_deref(),
            Some("haiku")
        );
        assert_eq!(alias("claude-fable-5-2@20261101").as_deref(), Some("fable"));
    }

    #[test]
    fn an_alias_is_named_as_its_agent_last_listed_it() {
        assert_eq!(model_short_name("sonnet"), "sonnet");
        let alias = |name: &str| crate::ModelOption {
            id: "sonnet".into(),
            name: name.into(),
            resolved: Some("claude-sonnet-5-5".into()),
            ..Default::default()
        };
        // A model that is its own ID names no alias.
        let pinned = crate::ModelOption {
            id: "claude-opus-4-6".into(),
            name: "Pinned".into(),
            resolved: Some("claude-opus-4-6".into()),
            ..Default::default()
        };
        learn_model_names(&[alias("Sonnet 5.5"), pinned]);
        assert_eq!(model_short_name("sonnet"), "Sonnet 5.5");
        assert_eq!(model_short_name("claude-opus-4-6"), "Opus 4.6");
        learn_model_names(&[alias("Sonnet 5.6")]);
        assert_eq!(model_short_name("sonnet"), "Sonnet 5.6");
    }

    #[test]
    fn claude_ids_read_as_names() {
        assert_eq!(model_short_name("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(model_short_name("claude-fable-5-2"), "Fable 5.2");
        assert_eq!(model_short_name("claude-haiku-4-5-20251001"), "Haiku 4.5");
        assert_eq!(model_short_name("claude-sonnet-4-5[1m]"), "Sonnet 4.5 1M");
        assert_eq!(model_short_name("claude-sonnet-4-5[]"), "Sonnet 4.5");
        assert_eq!(
            model_short_name("claude-3-5-sonnet-20241022"),
            "claude-3-5-sonnet-20241022"
        );
    }

    #[test]
    fn listed_names_drop_the_vendor_and_keep_the_version() {
        assert_eq!(model_short_name("Claude Opus 5.5"), "Opus 5.5");
        assert_eq!(model_short_name("Anthropic: Claude Opus 5.5"), "Opus 5.5");
        assert_eq!(
            model_short_name("Claude Opus 5.5 (High)"),
            "Opus 5.5 (High)"
        );
        // Nothing but a version and variants is left: the family stays.
        assert_eq!(model_short_name("Claude 4 Pro"), "Claude 4 Pro");
        // agy's own names, and IDs, show as they are.
        assert_eq!(
            model_short_name("Gemini 4 Neon (High)"),
            "Gemini 4 Neon (High)"
        );
        assert_eq!(model_short_name("gpt-5.2"), "gpt-5.2");
        assert_eq!(model_short_name("5.2"), "5.2");
    }

    #[test]
    fn a_claude_model_id_has_its_familys_alias() {
        let id = |m| claude_alias(m);
        assert_eq!(id("opus"), None);
        assert_eq!(id("claude-opus-5-5").as_deref(), Some("opus"));
        assert_eq!(id("claude-haiku-5-5-20260101").as_deref(), Some("haiku"));
        // An alias names a family, whichever version it resolves to.
        assert_eq!(id("claude-opus-5-6").as_deref(), Some("opus"));
        assert_eq!(id("claude-opus-5-5[1m]").as_deref(), Some("opus"));
        assert_eq!(id("claude-3-5-sonnet-20241022"), None);
        assert_eq!(id("gpt-5.2"), None);
        assert_eq!(id("Gemini 4 Neon (High)"), None);
    }

    /// Claude Code's models as its `initialize` answer lists them, read
    /// by `chasm_claude::listed_models`.
    fn claude_models() -> Vec<crate::ModelOption> {
        let option = |id: &str, resolved: &str, efforts: &[&str], default| crate::ModelOption {
            id: id.to_owned(),
            name: model_short_name(resolved),
            efforts: efforts.iter().map(|e| (*e).to_owned()).collect(),
            default,
            resolved: Some(resolved.to_owned()),
            ..Default::default()
        };
        let all = ["low", "medium", "high", "xhigh", "max"];
        vec![
            option("opus", "claude-opus-5-5", &all, true),
            option("fable", "claude-fable-5-2", &all, false),
            option("haiku", "claude-haiku-5-5", &all, false),
            option("claude-opus-4-6", "claude-opus-4-6", &all[..3], false),
            option(
                "claude-haiku-4-5-20251001",
                "claude-haiku-4-5-20251001",
                &[],
                false,
            ),
        ]
    }

    #[test]
    fn a_reported_claude_model_is_found_by_the_alias_it_resolves_from() {
        let models = claude_models();
        let id = |m| crate::ModelOption::find(&models, m).map(|o| o.id.as_str());
        assert_eq!(id("opus"), Some("opus"));
        assert_eq!(id("claude-opus-5-5"), Some("opus"));
        assert_eq!(id("us.anthropic.claude-opus-5-5-v1:0"), Some("opus"));
        assert_eq!(id("claude-opus-5-5[1m]"), Some("opus"));
        assert_eq!(id("claude-opus-4-6"), Some("claude-opus-4-6"));
        assert_eq!(id("Haiku 5.5"), Some("haiku"));
        assert_eq!(id("claude-sonnet-5-5"), None);
    }

    #[test]
    fn a_claude_start_choice_is_checked_against_its_reported_models() {
        let models = claude_models();
        let check = |model, effort| Harness::Claude.check_listed(&models, model, effort, None);
        // Aliases, and the IDs they resolve to, are accepted.
        assert!(check(Some("haiku"), Some("max")).is_ok());
        assert!(check(Some("claude-fable-5-2"), None).is_ok());
        assert!(check(Some("claude-opus-4-6"), Some("high")).is_ok());
        // A model Claude doesn't list is not, nor an effort its model lacks.
        let err = check(Some("sonnet"), None).unwrap_err();
        assert!(
            err.starts_with("unknown model \"sonnet\" for claude; one of opus, fable, haiku"),
            "{err}"
        );
        assert!(check(Some("claude-opus-4-6"), Some("max")).is_err());
        // Without a model, the effort is the default's.
        assert!(check(None, Some("xhigh")).is_ok());
        // A model without efforts leaves the effort to the harness's.
        assert!(check(Some("claude-haiku-4-5-20251001"), Some("low")).is_ok());
    }

    #[test]
    fn a_start_choice_is_checked_against_the_listed_models() {
        let option = |id: &str, efforts: &[&str], default| crate::ModelOption {
            id: id.to_owned(),
            name: id.to_uppercase(),
            efforts: efforts.iter().map(|e| (*e).to_owned()).collect(),
            default,
            ..Default::default()
        };
        let codex = [
            option("gpt-6.2-sol", &["low", "high"], true),
            option("gpt-6.2-astra", &["low", "high", "xhigh"], false),
        ];
        let check =
            |model, effort, default| Harness::Codex.check_listed(&codex, model, effort, default);
        assert!(check(Some("gpt-6.2-sol"), Some("high"), None).is_ok());
        // By the name the agent shows, too.
        assert!(check(Some("GPT-6.2-ASTRA"), None, None).is_ok());
        let err = check(Some("nope"), None, None).unwrap_err();
        assert_eq!(
            err,
            "unknown model \"nope\" for codex; one of gpt-6.2-sol, gpt-6.2-astra"
        );
        let err = check(Some("gpt-6.2-sol"), Some("xhigh"), None).unwrap_err();
        assert_eq!(
            err,
            "unknown effort \"xhigh\" for codex on gpt-6.2-sol; one of low, high"
        );
        // Without a model, the effort is the default model's.
        assert!(check(None, Some("xhigh"), None).is_err());
        assert!(check(None, Some("xhigh"), Some("gpt-6.2-astra")).is_ok());
        // Pi's models are `<provider>/<ID>`, and may be named without it.
        let pi = [option("openai/gpt-6.2-sol", &[], false)];
        assert!(
            Harness::Pi
                .check_listed(&pi, Some("gpt-6.2-sol"), Some("high"), None)
                .is_ok()
        );
        assert!(
            Harness::Pi
                .check_listed(&pi, Some("x/y"), None, None)
                .is_err()
        );
        // agy's models carry their levels as efforts.
        let agy = [option("gemini-4-neon", &["low", "high"], false)];
        assert!(
            Harness::Agy
                .check_listed(&agy, Some("gemini-4-neon"), Some("medium"), None)
                .is_err()
        );
        // Not knowing the models, anything goes.
        assert!(
            Harness::Codex
                .check_listed(&[], Some("nope"), Some("x"), None)
                .is_ok()
        );
        // A long list is cut.
        let many: Vec<_> = (0..50)
            .map(|n| option(&format!("m{n}"), &[], false))
            .collect();
        let err = Harness::Pi
            .check_listed(&many, Some("x/y"), None, None)
            .unwrap_err();
        assert!(err.ends_with(", m39, and 10 more"), "{err}");
    }

    #[test]
    fn a_start_choice_is_checked_against_what_the_harness_offers() {
        // Claude's models are those it lists, which `check_listed` checks.
        assert!(Harness::Claude.check_model("opus").is_ok());
        assert!(Harness::Claude.check_model("claude-opus-5-5").is_ok());
        assert!(Harness::Claude.check_model(" ").is_err());
        assert!(Harness::Agy.check_model("gemini-4-neon").is_ok());
        assert!(Harness::Agy.check_model(" ").is_err());
        assert!(Harness::Pi.check_model("x").is_err());
        assert!(Harness::Pi.check_model("/x").is_err());
        assert!(
            Harness::Pi
                .check_model("openai-codex/gpt-6.2-astra")
                .is_ok()
        );
        assert!(Harness::Codex.check_model("gpt-6.2-sol").is_ok());
        assert!(Harness::Codex.check_model(" ").is_err());
        assert!(Harness::Claude.check_effort("max").is_ok());
        assert!(Harness::Agy.check_effort("xhigh").is_ok());
        assert!(Harness::Agy.check_effort("max").is_err());
        assert!(Harness::Pi.check_effort("off").is_ok());
        let err = Harness::Pi.check_effort("ultra").unwrap_err();
        assert!(err.contains("one of off, minimal"), "{err}");
        // Codex's efforts are its models' own, which it lists.
        assert!(Harness::Codex.check_effort("high").is_ok());
        assert!(Harness::Codex.check_effort("").is_err());
        assert!(Harness::Claude.check_effort("").is_err());
    }
}
