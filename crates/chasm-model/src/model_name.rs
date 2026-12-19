//! The models a session can be switched to, and models' names as people
//! say them: the vendor dropped and the version kept, as t3code and Orca
//! show them ("Opus 5.5", not `opus` or "Claude Opus 5.5").

use crate::Harness;

/// A model a harness's sessions can be switched to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelChoice {
    /// What the agent takes: Claude Code's alias, such as `opus`.
    pub id: &'static str,
    /// Its short name.
    pub name: &'static str,
    /// What it is for, as the agent's own picker says.
    pub description: &'static str,
}

/// Claude Code's models, as its `/model` picker lists them.
const CLAUDE: &[ModelChoice] = &[
    ModelChoice {
        id: "fable",
        name: "Fable 5.2",
        description: "For the hardest, longest tasks",
    },
    ModelChoice {
        id: "opus",
        name: "Opus 5.5",
        description: "Best for everyday, complex tasks",
    },
    ModelChoice {
        id: "sonnet",
        name: "Sonnet 5.5",
        description: "Efficient for routine tasks",
    },
    ModelChoice {
        id: "haiku",
        name: "Haiku 5.5",
        description: "Fastest for quick answers",
    },
];

impl Harness {
    /// The models a session of this harness can be switched to, in menu
    /// order, as known without an agent running; none for a harness with
    /// [`reported_models`](crate::HarnessCaps::reported_models), whose
    /// agent lists them.
    pub fn models(self) -> &'static [ModelChoice] {
        match self {
            Self::Claude => CLAUDE,
            Self::Pi | Self::Agy | Self::Codex | Self::OpenCode => &[],
        }
    }

    /// Whether `model` can be what a session of this harness starts on:
    /// one of its [`models`](Self::models); for a harness that lists its
    /// models only once an agent runs, a name of the form it takes, which
    /// the list, once read, decides.
    pub fn check_model(self, model: &str) -> Result<(), String> {
        if self.caps().reported_models {
            let named = match self {
                // `<provider>/<model ID>`, as Pi's `set_model` takes it.
                Self::Pi | Self::OpenCode => model.split_once('/').is_some_and(|(provider, id)| {
                    !provider.trim().is_empty() && !id.trim().is_empty()
                }),
                _ => !model.trim().is_empty(),
            };
            return match named {
                true => Ok(()),
                false => Err(format!(
                    "{model:?} isn't a model name {self} takes{}",
                    if matches!(self, Self::Pi | Self::OpenCode) {
                        "; use <provider>/<model>"
                    } else {
                        ""
                    }
                )),
            };
        }
        if self.models().iter().any(|m| m.id == model) {
            return Ok(());
        }
        let ids: Vec<_> = self.models().iter().map(|m| m.id).collect();
        Err(format!(
            "unknown model {model:?} for {self}; one of {}",
            ids.join(", ")
        ))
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

    /// The choice that is `model`, by its ID or by a model the agent
    /// resolves it to: Claude Code's aliases name a family, so
    /// `claude-opus-5-5`, `claude-opus-5-6` and `claude-opus-5-5[1m]` are
    /// all `opus`, and so is a provider's form such as
    /// `us.anthropic.claude-opus-5-5-v1:0`.
    pub fn model_choice(self, model: &str) -> Option<&'static ModelChoice> {
        let family = claude_family(model);
        self.models()
            .iter()
            .find(|c| c.id == model || family.as_deref() == Some(c.id))
    }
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

/// `model` as people say it. A model choice's ID is its name; a Claude
/// model ID such as `claude-opus-5-5` is `Opus 5.5`, with a dated
/// snapshot's date left out and a `[1m]` window kept as `1M`, and so is
/// one in a cloud provider's or gateway's form ([`canonical_model_id`]);
/// a listed
/// name loses a `Vendor: ` prefix and a `Claude ` family where what is
/// left still names a model ("Claude Opus 5.5 (High)" is
/// "Opus 5.5 (High)"). Anything else shows as it is, such as agy's
/// "Gemini 4 Neon (High)".
pub fn model_short_name(model: &str) -> String {
    if let Some(choice) = Harness::ALL
        .iter()
        .flat_map(|h| h.models())
        .find(|c| c.id == model)
    {
        return choice.name.to_owned();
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

/// A Claude model ID's family, such as `opus`, if `id` is one.
fn claude_family(id: &str) -> Option<String> {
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
        let choice = |id| Harness::Claude.model_choice(id).map(|c| c.id);
        assert_eq!(choice("anthropic.claude-opus-5-5"), Some("opus"));
        assert_eq!(choice("eu.anthropic.claude-haiku-5-5-v1:0"), Some("haiku"));
        assert_eq!(choice("claude-fable-5-2@20261101"), Some("fable"));
    }

    #[test]
    fn choices_are_named_by_their_short_name() {
        assert_eq!(model_short_name("fable"), "Fable 5.2");
        assert_eq!(model_short_name("opus"), "Opus 5.5");
        assert_eq!(model_short_name("sonnet"), "Sonnet 5.5");
        assert_eq!(model_short_name("haiku"), "Haiku 5.5");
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
    fn a_reported_model_is_found_among_the_choices() {
        let id = |m| Harness::Claude.model_choice(m).map(|c| c.id);
        assert_eq!(id("opus"), Some("opus"));
        assert_eq!(id("claude-opus-5-5"), Some("opus"));
        assert_eq!(id("claude-haiku-5-5-20260101"), Some("haiku"));
        // An alias names a family, whichever version it resolves to.
        assert_eq!(id("claude-opus-5-6"), Some("opus"));
        assert_eq!(id("claude-opus-5-5[1m]"), Some("opus"));
        assert_eq!(id("claude-3-5-sonnet-20241022"), None);
        assert_eq!(id("gpt-5.2"), None);
        assert_eq!(Harness::Agy.model_choice("Gemini 4 Neon (High)"), None);
    }

    #[test]
    fn a_start_choice_is_checked_against_the_listed_models() {
        let option = |id: &str, efforts: &[&str], default| crate::ModelOption {
            id: id.to_owned(),
            name: id.to_uppercase(),
            provider: None,
            efforts: efforts.iter().map(|e| (*e).to_owned()).collect(),
            default,
            default_effort: None,
            speeds: Vec::new(),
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
        assert!(Harness::Claude.check_model("opus").is_ok());
        let err = Harness::Claude.check_model("gpt").unwrap_err();
        assert!(err.contains("one of fable, opus, sonnet, haiku"), "{err}");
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
