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
    /// order; none for a harness without
    /// [`model_picker`](crate::HarnessCaps::model_picker).
    pub fn models(self) -> &'static [ModelChoice] {
        match self {
            Self::Claude => CLAUDE,
            Self::Pi | Self::Agy | Self::Codex => &[],
        }
    }

    /// The choice that is `model`, by its ID or by a model the agent
    /// resolves it to: Claude Code's aliases name a family, so
    /// `claude-opus-5-5`, `claude-opus-5-6` and `claude-opus-5-5[1m]` are
    /// all `opus`.
    pub fn model_choice(self, model: &str) -> Option<&'static ModelChoice> {
        let family = claude_family(model);
        self.models()
            .iter()
            .find(|c| c.id == model || family == Some(c.id))
    }
}

/// `model` as people say it. A model choice's ID is its name; a Claude
/// model ID such as `claude-opus-5-5` is `Opus 5.5`, with a dated
/// snapshot's date left out and a `[1m]` window kept as `1M`; a listed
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

/// A Claude model ID's family, such as `opus`, if `id` is one.
fn claude_family(id: &str) -> Option<&str> {
    claude_id_name(id)?;
    let base = id.split_once('[').map_or(id, |(base, _)| base);
    base.strip_prefix("claude-")?.split('-').next()
}

/// A Claude model ID's name, if `id` is one.
fn claude_id_name(id: &str) -> Option<String> {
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
}
