//! The harness, model and effort `chasm agent new` starts an agent with,
//! and where each comes from. Each is taken from the first of: its flag,
//! the `--agent` preset, the agent session running the command, and for
//! the harness `agents.default_harness`, else Claude. The calling
//! session's model and effort go only with its harness: an agent of
//! another harness starts on that harness's own defaults.

use anyhow::Result;
use chasm_config::AgentPreset;
use chasm_model::Harness;
use serde_json::{Value, json};

/// Where a choice came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// `--harness`, `--model` or `--effort`.
    Flag,
    /// The `--agent` preset of this name.
    Preset(String),
    /// The agent session running the command.
    Caller,
    /// `agents.default_harness`.
    Config,
    /// Nothing chose it.
    Default,
}

impl Source {
    fn key(&self) -> &'static str {
        match self {
            Self::Flag => "flag",
            Self::Preset(_) => "preset",
            Self::Caller => "caller",
            Self::Config => "config",
            Self::Default => "default",
        }
    }

    /// Where it came from, in words; `flag` names the flag.
    fn describe(&self, flag: &str) -> String {
        match self {
            Self::Flag => format!("from {flag}"),
            Self::Preset(name) => format!("from preset {name}"),
            Self::Caller => "from the calling session".to_owned(),
            Self::Config => "from agents.default_harness".to_owned(),
            Self::Default => "by default".to_owned(),
        }
    }
}

/// A value and where it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice<T> {
    pub value: T,
    pub source: Source,
}

/// What the agent session running the command is set to now: its
/// harness, and the model and effort its next turn takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    pub harness: Harness,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// What `new`'s flags chose.
#[derive(Clone, Debug, Default)]
pub struct Flags {
    pub harness: Option<Harness>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// The start chosen: a model or effort that is `None` leaves the
/// harness's own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chosen {
    pub harness: Choice<Harness>,
    pub model: Option<Choice<String>>,
    pub effort: Option<Choice<String>>,
}

/// Picks the start; `config_default` reads `agents.default_harness`, only
/// when nothing before it chooses the harness.
pub fn resolve(
    flags: Flags,
    preset: Option<(String, AgentPreset)>,
    caller: Option<Caller>,
    config_default: impl FnOnce() -> Result<Option<Harness>>,
) -> Result<Chosen> {
    let (name, preset) = preset.unzip();
    let preset = preset.unwrap_or_default();
    let from_preset = || Source::Preset(name.clone().unwrap_or_default());
    let pick = |flag: Option<String>, preset: Option<String>| {
        (flag.map(|v| (v, Source::Flag))).or(preset.map(|v| (v, from_preset())))
    };
    let harness = match (flags.harness, preset.harness, &caller) {
        (Some(h), ..) => (h, Source::Flag),
        (None, Some(h), _) => (h, from_preset()),
        (None, None, Some(c)) => (c.harness, Source::Caller),
        (None, None, None) => match config_default()? {
            Some(h) => (h, Source::Config),
            None => (Harness::Claude, Source::Default),
        },
    };
    // The caller's model and effort suit its harness alone.
    let caller = caller.filter(|c| c.harness == harness.0);
    let inherit = |v: Option<String>| v.map(|v| (v, Source::Caller));
    let model = pick(flags.model, preset.model).or_else(|| inherit(caller.clone()?.model));
    let effort = pick(flags.effort, preset.effort).or_else(|| inherit(caller?.effort));
    Ok(Chosen {
        harness: Choice::of(harness),
        model: model.map(Choice::of),
        effort: effort.map(Choice::of),
    })
}

impl<T> Choice<T> {
    fn of((value, source): (T, Source)) -> Self {
        Self { value, source }
    }
}

impl Chosen {
    /// One line: the values, then where they came from, once if all came
    /// from the same place, else after each, as in
    /// `codex · gpt-6.2-astra · high (from the calling session)`.
    pub fn describe(&self) -> String {
        let fields: Vec<(&str, &Source, &str)> = [
            Some((
                self.harness.value.as_str(),
                &self.harness.source,
                "--harness",
            )),
            (self.model.as_ref()).map(|c| (c.value.as_str(), &c.source, "--model")),
            (self.effort.as_ref()).map(|c| (c.value.as_str(), &c.source, "--effort")),
        ]
        .into_iter()
        .flatten()
        .collect();
        let (_, first, _) = fields[0];
        if fields.iter().all(|(_, s, _)| *s == first) {
            let values: Vec<_> = fields.iter().map(|(v, ..)| *v).collect();
            let flag = match fields.len() {
                1 => "--harness",
                _ => "flags",
            };
            return format!("{} ({})", values.join(" · "), first.describe(flag));
        }
        let parts: Vec<_> = (fields.iter())
            .map(|(v, s, flag)| format!("{v} ({})", s.describe(flag)))
            .collect();
        parts.join(" · ")
    }

    /// For `--json`: each field's value and source, `null` where the
    /// harness's own is left.
    pub fn json(&self) -> Value {
        let field = |c: Option<(&str, &Source)>| match c {
            None => Value::Null,
            Some((value, source)) => {
                let mut v = json!({ "value": value, "source": source.key() });
                if let Source::Preset(name) = source {
                    v["preset"] = json!(name);
                }
                v
            }
        };
        json!({
            "harness": field(Some((self.harness.value.as_str(), &self.harness.source))),
            "model": field(self.model.as_ref().map(|c| (c.value.as_str(), &c.source))),
            "effort": field(self.effort.as_ref().map(|c| (c.value.as_str(), &c.source))),
        })
    }

    /// Why chasmd can't start the harness, with how to choose another where
    /// no flag chose it.
    pub fn unavailable(&self, reason: String) -> String {
        match &self.harness.source {
            Source::Flag => reason,
            source => format!(
                "{reason}\n{} is {}; pass --harness to start another",
                self.harness.value.as_str(),
                source.describe("--harness"),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codex_caller() -> Caller {
        Caller {
            harness: Harness::Codex,
            model: Some("gpt-6.2-astra".into()),
            effort: Some("high".into()),
        }
    }

    fn no_config() -> Result<Option<Harness>> {
        Ok(None)
    }

    fn of(value: &str, source: Source) -> Option<Choice<String>> {
        Some(Choice {
            value: value.into(),
            source,
        })
    }

    #[test]
    fn a_codex_caller_s_harness_model_and_effort_are_inherited() {
        let chosen = resolve(Flags::default(), None, Some(codex_caller()), || {
            panic!("the config isn't read")
        })
        .unwrap();
        assert_eq!(
            chosen,
            Chosen {
                harness: Choice {
                    value: Harness::Codex,
                    source: Source::Caller
                },
                model: of("gpt-6.2-astra", Source::Caller),
                effort: of("high", Source::Caller),
            }
        );
        assert_eq!(
            chosen.describe(),
            "codex · gpt-6.2-astra · high (from the calling session)"
        );
        let json = chosen.json();
        assert_eq!(json["harness"]["value"], "codex");
        assert_eq!(json["model"]["source"], "caller");
    }

    #[test]
    fn a_harness_flag_unlike_the_caller_s_drops_its_model_and_effort() {
        let flags = Flags {
            harness: Some(Harness::Claude),
            ..Flags::default()
        };
        let chosen = resolve(flags, None, Some(codex_caller()), no_config).unwrap();
        assert_eq!(chosen.harness.value, Harness::Claude);
        assert_eq!(chosen.harness.source, Source::Flag);
        assert_eq!(chosen.model, None);
        assert_eq!(chosen.effort, None);
        assert_eq!(chosen.describe(), "claude (from --harness)");
        assert_eq!(chosen.json()["model"], Value::Null);

        // The caller's own harness keeps them, beside a flag's model.
        let flags = Flags {
            harness: Some(Harness::Codex),
            model: Some("gpt-5.5".into()),
            ..Flags::default()
        };
        let chosen = resolve(flags, None, Some(codex_caller()), no_config).unwrap();
        assert_eq!(chosen.model, of("gpt-5.5", Source::Flag));
        assert_eq!(chosen.effort, of("high", Source::Caller));
        assert_eq!(
            chosen.describe(),
            "codex (from --harness) · gpt-5.5 (from --model) · high (from the calling session)"
        );
    }

    #[test]
    fn a_preset_wins_over_the_caller() {
        let preset = AgentPreset {
            harness: Some(Harness::Claude),
            model: Some("opus".into()),
            effort: None,
        };
        let chosen = resolve(
            Flags::default(),
            Some(("quick".into(), preset)),
            Some(codex_caller()),
            no_config,
        )
        .unwrap();
        let quick = || Source::Preset("quick".into());
        assert_eq!(chosen.harness.value, Harness::Claude);
        assert_eq!(chosen.harness.source, quick());
        assert_eq!(chosen.model, of("opus", quick()));
        assert_eq!(chosen.effort, None);
        assert_eq!(chosen.describe(), "claude · opus (from preset quick)");
        assert_eq!(chosen.json()["model"]["preset"], "quick");

        // A preset without a harness leaves the caller's, with its effort.
        let preset = AgentPreset {
            effort: Some("low".into()),
            ..AgentPreset::default()
        };
        let chosen = resolve(
            Flags::default(),
            Some(("lite".into(), preset)),
            Some(codex_caller()),
            no_config,
        )
        .unwrap();
        assert_eq!(chosen.harness.source, Source::Caller);
        assert_eq!(chosen.model, of("gpt-6.2-astra", Source::Caller));
        assert_eq!(chosen.effort, of("low", Source::Preset("lite".into())));
    }

    #[test]
    fn without_a_caller_the_config_default_then_claude() {
        let chosen = resolve(Flags::default(), None, None, || Ok(Some(Harness::Pi))).unwrap();
        assert_eq!(chosen.harness.value, Harness::Pi);
        assert_eq!(chosen.harness.source, Source::Config);
        assert_eq!(chosen.describe(), "pi (from agents.default_harness)");

        let chosen = resolve(Flags::default(), None, None, no_config).unwrap();
        assert_eq!(chosen.harness.value, Harness::Claude);
        assert_eq!(chosen.harness.source, Source::Default);
        assert_eq!(chosen.describe(), "claude (by default)");
    }

    #[test]
    fn an_unavailable_harness_says_where_it_came_from() {
        let chosen = resolve(Flags::default(), None, Some(codex_caller()), no_config).unwrap();
        assert_eq!(
            chosen.unavailable("chasm can't run codex: off".into()),
            "chasm can't run codex: off\n\
             codex is from the calling session; pass --harness to start another"
        );
        let flags = Flags {
            harness: Some(Harness::Codex),
            ..Flags::default()
        };
        let chosen = resolve(flags, None, None, no_config).unwrap();
        assert_eq!(chosen.unavailable("x".into()), "x");
    }
}
