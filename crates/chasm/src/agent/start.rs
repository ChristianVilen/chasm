//! The harness, model and effort `chasm agent new` starts an agent with,
//! and where each comes from. The harness is taken from the first of: its
//! flag, the `--agent` preset, the agent session running the command,
//! `agents.default_harness`, else Claude. The model and effort are taken
//! from their flags, else the preset, else left to the harness's own
//! settings, as for a new chat in the app: never from the calling
//! session.

use anyhow::Result;
use chasm_config::AgentPreset;
use chasm_model::Harness;
use chasm_protocol::{Preset, StartDefaults};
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
    /// Left to the harness, whose settings name it.
    Settings(Harness),
    /// Left to the harness, whose settings name none: its built-in one.
    Builtin(Harness),
}

impl Source {
    fn key(&self) -> &'static str {
        match self {
            Self::Flag => "flag",
            Self::Preset(_) => "preset",
            Self::Caller => "caller",
            Self::Config => "config",
            Self::Default => "default",
            Self::Settings(_) => "settings",
            Self::Builtin(_) => "builtin",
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
            Self::Settings(h) => format!("from {}'s settings", h.as_str()),
            Self::Builtin(h) => format!("{}'s default", h.as_str()),
        }
    }
}

/// A value and where it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice<T> {
    pub value: T,
    pub source: Source,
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

/// Picks the start; `caller` is the harness of the agent session running
/// the command, and `config_default` reads `agents.default_harness`, only
/// when nothing before it chooses the harness.
pub fn resolve(
    flags: Flags,
    preset: Option<(String, AgentPreset)>,
    caller: Option<Harness>,
    config_default: impl FnOnce() -> Result<Option<Harness>>,
) -> Result<Chosen> {
    let (name, preset) = preset.unzip();
    let preset = preset.unwrap_or_default();
    let from_preset = || Source::Preset(name.clone().unwrap_or_default());
    let pick = |flag: Option<String>, preset: Option<String>| {
        (flag.map(|v| (v, Source::Flag))).or(preset.map(|v| (v, from_preset())))
    };
    let harness = match (flags.harness, preset.harness, caller) {
        (Some(h), ..) => (h, Source::Flag),
        (None, Some(h), _) => (h, from_preset()),
        (None, None, Some(h)) => (h, Source::Caller),
        (None, None, None) => match config_default()? {
            Some(h) => (h, Source::Config),
            None => (Harness::Claude, Source::Default),
        },
    };
    let model = pick(flags.model, preset.model);
    let effort = pick(flags.effort, preset.effort);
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
    /// With the model and effort left to the harness filled in from
    /// `defaults`, chasmd's reading of what the new agent starts with,
    /// where it knows them.
    pub fn with_defaults(&self, defaults: Option<&StartDefaults>) -> Self {
        let harness = self.harness.value;
        let fill = |chosen: &Option<Choice<String>>, default: Option<&Preset>| {
            chosen.clone().or_else(|| {
                Some(match default? {
                    Preset::Set { value } => Choice {
                        value: value.clone(),
                        source: Source::Settings(harness),
                    },
                    Preset::Fallback { value } => Choice {
                        value: value.clone(),
                        source: Source::Builtin(harness),
                    },
                })
            })
        };
        Self {
            harness: self.harness.clone(),
            model: fill(&self.model, defaults.and_then(|d| d.model.as_ref())),
            effort: fill(&self.effort, defaults.and_then(|d| d.effort.as_ref())),
        }
    }

    /// One line: the values, then where they came from, once if all came
    /// from the same place, else after each run of values from one place,
    /// as in `claude (from the calling session) · opus · medium (from
    /// claude's settings)`.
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
        let mut parts = Vec::new();
        for run in fields.chunk_by(|(_, a, _), (_, b, _)| a == b) {
            let values: Vec<_> = run.iter().map(|(v, ..)| *v).collect();
            let (_, source, flag) = run[0];
            let flag = match run.len() {
                1 => flag,
                _ => "flags",
            };
            parts.push(format!(
                "{} ({})",
                values.join(" · "),
                source.describe(flag)
            ));
        }
        parts.join(" · ")
    }

    /// For `--json`: each field's value and source, `null` where the
    /// harness's own is left and unknown.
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

    fn no_config() -> Result<Option<Harness>> {
        Ok(None)
    }

    fn of(value: &str, source: Source) -> Option<Choice<String>> {
        Some(Choice {
            value: value.into(),
            source,
        })
    }

    fn defaults(model: Option<Preset>, effort: Option<Preset>) -> StartDefaults {
        StartDefaults {
            model,
            effort,
            ..StartDefaults::default()
        }
    }

    fn set(value: &str) -> Option<Preset> {
        Some(Preset::Set {
            value: value.into(),
        })
    }

    #[test]
    fn a_caller_lends_its_harness_but_not_its_model_or_effort() {
        let chosen = resolve(Flags::default(), None, Some(Harness::Codex), || {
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
                model: None,
                effort: None,
            }
        );
        assert_eq!(chosen.describe(), "codex (from the calling session)");
        let json = chosen.json();
        assert_eq!(json["harness"]["source"], "caller");
        assert_eq!(json["model"], Value::Null);
        assert_eq!(json["effort"], Value::Null);

        // The harness's own, as chasmd reads them, show where they're
        // known.
        let fallback = Some(Preset::Fallback {
            value: "medium".into(),
        });
        let shown = chosen.with_defaults(Some(&defaults(set("gpt-5.5"), fallback)));
        assert_eq!(shown.model, of("gpt-5.5", Source::Settings(Harness::Codex)));
        assert_eq!(shown.effort, of("medium", Source::Builtin(Harness::Codex)));
        assert_eq!(
            shown.describe(),
            "codex (from the calling session) · gpt-5.5 (from codex's settings) \
             · medium (codex's default)"
        );
        assert_eq!(shown.json()["model"]["source"], "settings");
        assert_eq!(shown.json()["effort"]["source"], "builtin");
        assert_eq!(chosen.with_defaults(None), chosen);
    }

    #[test]
    fn flags_win_and_the_rest_is_the_harness_s_own() {
        let flags = Flags {
            harness: Some(Harness::Claude),
            model: Some("opus".into()),
            effort: Some("low".into()),
        };
        let chosen = resolve(flags, None, Some(Harness::Codex), no_config).unwrap();
        assert_eq!(chosen.harness.source, Source::Flag);
        assert_eq!(chosen.model, of("opus", Source::Flag));
        assert_eq!(chosen.effort, of("low", Source::Flag));
        assert_eq!(chosen.describe(), "claude · opus · low (from flags)");
        // What flags chose is kept over the harness's own.
        let shown = chosen.with_defaults(Some(&defaults(set("sonnet"), set("high"))));
        assert_eq!(shown, chosen);

        let flags = Flags {
            effort: Some("high".into()),
            ..Flags::default()
        };
        let chosen = resolve(flags, None, Some(Harness::Claude), no_config).unwrap();
        assert_eq!(chosen.model, None);
        let shown = chosen.with_defaults(Some(&defaults(set("opus"), set("medium"))));
        assert_eq!(
            shown.describe(),
            "claude (from the calling session) · opus (from claude's settings) \
             · high (from --effort)"
        );
    }

    #[test]
    fn a_preset_wins_over_the_caller_and_flags_over_the_preset() {
        let preset = AgentPreset {
            harness: Some(Harness::Claude),
            model: Some("opus".into()),
            effort: Some("low".into()),
        };
        let flags = Flags {
            effort: Some("high".into()),
            ..Flags::default()
        };
        let chosen = resolve(
            flags,
            Some(("quick".into(), preset)),
            Some(Harness::Codex),
            no_config,
        )
        .unwrap();
        let quick = || Source::Preset("quick".into());
        assert_eq!(chosen.harness.value, Harness::Claude);
        assert_eq!(chosen.harness.source, quick());
        assert_eq!(chosen.model, of("opus", quick()));
        assert_eq!(chosen.effort, of("high", Source::Flag));
        assert_eq!(
            chosen.describe(),
            "claude · opus (from preset quick) · high (from --effort)"
        );
        assert_eq!(chosen.json()["model"]["preset"], "quick");

        // A preset without a harness leaves the caller's, beside its effort.
        let preset = AgentPreset {
            effort: Some("low".into()),
            ..AgentPreset::default()
        };
        let chosen = resolve(
            Flags::default(),
            Some(("lite".into(), preset)),
            Some(Harness::Codex),
            no_config,
        )
        .unwrap();
        assert_eq!(chosen.harness.source, Source::Caller);
        assert_eq!(chosen.model, None);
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
        let chosen = resolve(Flags::default(), None, Some(Harness::Codex), no_config).unwrap();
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
