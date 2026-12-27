//! What a session's agent starts with where the user chose nothing: the
//! model, permission mode and reasoning effort its harness's own settings
//! name, read the way the harness reads them, so a composer can show them
//! before the first run. Only files are read; what the harness decides at
//! launch from its account or a server stays unknown.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chasm_model::{Harness, claude_alias, model_short_name};
use chasm_protocol::{Preset, StartDefaults};
use serde_json::Value;

/// Where a harness's settings are: the environment its agent gets, the
/// user's home and the session's directory.
pub(crate) struct Sources<'a> {
    pub env: &'a HashMap<String, String>,
    pub home: &'a Path,
    pub cwd: &'a Path,
}

impl Sources<'_> {
    fn var(&self, key: &str) -> Option<&str> {
        self.env
            .get(key)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    }

    /// `harness`'s configuration directory in `self.env`, else its default under `self.home`.
    fn harness_dir(&self, harness: Harness) -> PathBuf {
        let env_val = harness.config_env_var().and_then(|v| self.var(v));
        harness
            .resolve_config_dir(env_val, Some(self.home))
            .unwrap_or_else(|| harness.default_config_dir(self.home))
    }
}

/// What a session of `harness` in `cwd` in `profile` would start with, on
/// `chosen` or its default model: its settings as read now, with the model
/// and effort its agent said it starts on while listing its commands.
pub(crate) fn of_new(
    shared: Option<&crate::Shared>,
    db: &rusqlite::Connection,
    profile: &crate::profile::Profile,
    harness: Harness,
    cwd: &Path,
    chosen: Option<&str>,
) -> StartDefaults {
    // Where Claude run there last said it keeps its settings, without
    // profiles; a profile's Claude keeps them in its own.
    let claude_config = (harness == Harness::Claude && !profile.is_configured())
        .then(|| crate::claude_jsonl::reported_for(db, cwd))
        .and_then(|found| {
            found
                .inspect_err(|e| eprintln!("chasmd: cannot read Claude's config dirs: {e}"))
                .ok()
                .flatten()
        });
    let mut defaults = of_session(profile, harness, cwd, chosen, claude_config);
    let model = chosen.or(defaults.model.as_ref().map(Preset::value));
    let (listed, asked) = shared.map_or_else(Default::default, |shared| {
        (shared.engine().slash()).start_model(harness, cwd, profile, model)
    });
    defaults.listed_model = listed;
    defaults.effort = start_effort(harness, defaults.effort, asked);
    defaults
}

/// The effort a session starts on: what the harness's settings name,
/// `read`, and what the agent answered of its own, `asked`, while it
/// listed its commands. Claude's answer counts everything its settings
/// say and more, its organization's limits and its model's default, so
/// it leads; another agent's only gives the model's default.
pub(crate) fn start_effort(
    harness: Harness,
    read: Option<Preset>,
    asked: Option<String>,
) -> Option<Preset> {
    match (read, asked) {
        (Some(Preset::Set { .. }), Some(value)) if harness == Harness::Claude => {
            Some(Preset::Set { value })
        }
        (read @ Some(Preset::Set { .. }), _) | (read, None) => read,
        (_, Some(value)) => Some(Preset::Fallback { value }),
    }
}

/// The defaults of a session of `harness` in `cwd` in `profile`, from the
/// environment its agent would start with, or for Claude from
/// `claude_config` where given: the configuration directory a Claude run
/// there reported using. `model` is the model chosen for it, which
/// settings per model depend on.
pub(crate) fn of_session(
    profile: &crate::profile::Profile,
    harness: Harness,
    cwd: &Path,
    model: Option<&str>,
    claude_config: Option<PathBuf>,
) -> StartDefaults {
    let driver = super::driver(harness);
    let Ok(env) = crate::launch::agent_env(profile, driver, None) else {
        return StartDefaults::default();
    };
    let mut env: HashMap<String, String> = env.into_iter().collect();
    let Some(home) = env.get("HOME").map(PathBuf::from) else {
        return StartDefaults::default();
    };
    if let (Harness::Claude, Some(config)) = (
        harness,
        claude_config.and_then(|c| c.into_os_string().into_string().ok()),
    ) {
        set_claude_config(&mut env, &home, config);
    }
    resolve(
        harness,
        &Sources {
            env: &env,
            home: &home,
            cwd,
        },
        model,
    )
}

/// Names Claude's configuration directory `config` in `env`, a child's,
/// unless it is the default `~/.claude`, for which the variable is unset.
pub(crate) fn set_claude_config(env: &mut HashMap<String, String>, home: &Path, config: String) {
    if crate::profile::is_default_claude_dir(Path::new(&config), Some(home)) {
        env.remove(Harness::CLAUDE_CONFIG_ENV);
    } else {
        env.insert(Harness::CLAUDE_CONFIG_ENV.to_owned(), config);
    }
}

/// The defaults of a session of `harness` with settings in `src`.
pub(crate) fn resolve(harness: Harness, src: &Sources<'_>, model: Option<&str>) -> StartDefaults {
    match harness {
        Harness::Claude => claude(src, model),
        Harness::Codex => codex(src),
        Harness::Pi => pi(src),
        Harness::Agy => agy(src),
        Harness::OpenCode => StartDefaults::default(),
    }
}

fn set(value: &str) -> Option<Preset> {
    Some(Preset::Set {
        value: value.to_owned(),
    })
}

/// The longest settings file read; one longer is passed over.
const MAX_SETTINGS: u64 = 1 << 20;

/// The text of the settings file at `path`: a regular file, so a pipe a
/// project puts there doesn't hold chasmd up, and not too long.
fn read_settings(path: &Path) -> Option<String> {
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_SETTINGS {
        return None;
    }
    let mut text = String::new();
    file.take(MAX_SETTINGS).read_to_string(&mut text).ok()?;
    Some(text)
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&read_settings(path)?).ok()
}

/// The string at `path` in the last of `layers` that has one.
fn last_str<'a>(layers: &'a [Value], path: &[&str]) -> Option<&'a str> {
    layers.iter().rev().find_map(|layer| {
        path.iter()
            .try_fold(layer, |v, key| v.get(key))?
            .as_str()
            .filter(|s| !s.is_empty())
    })
}

/// Claude Code: `ANTHROPIC_MODEL`, else the `model` of its settings, user
/// (`CLAUDE_CONFIG_DIR`, else `~/.claude`) then the project's shared and
/// local ones, the last that names one winning; an alias such as `opus`
/// is what `ANTHROPIC_DEFAULT_OPUS_MODEL` says, if it says. The effort is
/// `CLAUDE_CODE_EFFORT_LEVEL` (`auto` and `unset` leave it to the model),
/// else that of the first settings file, project local first, naming one:
/// its `modelSettings.<model>.effortLevel`, else its `effortLevel`, which
/// Claude takes of a project's settings but not the user's, keeping the
/// user's per model. Without one the model's own default applies, which
/// rests on Anthropic's servers, so it is unknown until Claude is asked
/// ([`crate::slash`]). The mode is their `permissions.defaultMode`, which
/// only the user's may set to one that runs tools unasked
/// (`bypassPermissions`, `auto`): a repository's can't. Without a model
/// named its default rests on the account, so it is unknown.
fn claude(src: &Sources<'_>, chosen: Option<&str>) -> StartDefaults {
    let config = src.harness_dir(Harness::Claude);
    let project = src.cwd.join(".claude");
    let user = read_json(&config.join("settings.json"));
    let projects: Vec<Value> = [
        project.join("settings.json"),
        project.join("settings.local.json"),
    ]
    .iter()
    .filter_map(|p| read_json(p))
    .collect();
    let mode = (projects.iter().rev())
        .filter_map(|layer| layer.get("permissions")?.get("defaultMode")?.as_str())
        .find(|m| !m.is_empty() && !matches!(*m, "bypassPermissions" | "auto"))
        .or_else(|| {
            let user = user.as_ref()?;
            user.get("permissions")?.get("defaultMode")?.as_str()
        })
        .filter(|m| !m.is_empty())
        .map(str::to_owned);
    let projects_len = projects.len();
    let layers: Vec<Value> = user.into_iter().chain(projects).collect();
    let named = src
        .var("ANTHROPIC_MODEL")
        .or_else(|| last_str(&layers, &["model"]));
    let model = named.map(|m| {
        let alias = format!("ANTHROPIC_DEFAULT_{}_MODEL", m.to_uppercase());
        src.var(&alias).unwrap_or(m).to_owned()
    });
    // Settings per model are keyed by model ID or alias: two forms of one
    // version are one model, and an alias is the newest version of its
    // family the settings name, as it resolves to its family's latest.
    let target = chosen.or(model.as_deref());
    let keys: Vec<&str> = (layers.iter())
        .filter_map(|l| l.get("modelSettings")?.as_object())
        .flat_map(|m| m.keys().map(String::as_str))
        .chain(target)
        .collect();
    let newest = |alias: &str| {
        (keys.iter().copied())
            .filter(|k| claude_alias(k).as_deref() == Some(alias))
            .max_by_key(|k| claude_version(k))
    };
    let one = |a: &str, b: &str| a == b || model_short_name(a) == model_short_name(b);
    let same = |key: &str| {
        target.is_some_and(|t| {
            one(key, t)
                || newest(t).is_some_and(|id| one(key, id))
                || newest(key).is_some_and(|id| one(id, t))
        }) || (chosen.is_none() && named == Some(key))
    };
    fn level(v: &Value) -> Option<&str> {
        v.get("effortLevel")?.as_str().filter(|e| !e.is_empty())
    }
    let per_model = |layer: &Value| {
        let models = layer.get("modelSettings")?.as_object()?;
        models
            .iter()
            .filter(|(key, _)| same(key))
            .find_map(|(_, s)| level(s).map(str::to_owned))
    };
    let effort = match src.var("CLAUDE_CODE_EFFORT_LEVEL") {
        Some(e) if e.eq_ignore_ascii_case("auto") || e.eq_ignore_ascii_case("unset") => None,
        Some(e) => Some(e.to_lowercase()),
        None => {
            // The user's settings come first in `layers`.
            let first_project = layers.len() - projects_len;
            (layers.iter().enumerate().rev()).find_map(|(i, layer)| {
                per_model(layer).or_else(|| {
                    let level = level(layer).filter(|_| i >= first_project)?;
                    Some(level.to_owned())
                })
            })
        }
    };
    let auto_disabled = layers
        .iter()
        .any(|s| s["permissions"]["disableAutoMode"] == "disable");
    StartDefaults {
        auto_disabled,
        model: model.as_deref().and_then(set),
        mode: mode
            .as_deref()
            .filter(|m| !auto_disabled || *m != "auto")
            .and_then(set),
        listed_model: None,
        effort: effort.as_deref().and_then(set),
        others: Vec::new(),
        picked: None,
    }
}

/// A Claude model ID's version, such as `[5, 5]` for `claude-opus-5-5`.
fn claude_version(id: &str) -> Option<Vec<u32>> {
    let id = chasm_model::canonical_model_id(id);
    let base = id.split_once('[').map_or(&*id, |(base, _)| base);
    let parts = base.strip_prefix("claude-")?.split('-').skip(1);
    Some(
        parts
            .filter(|p| p.len() < 8)
            .map_while(|p| p.parse().ok())
            .collect(),
    )
}

/// Codex: `model` and `model_reasoning_effort` of `config.toml` in
/// `CODEX_HOME`, else `~/.codex`. Without them its default is whatever
/// its model catalog ranks first, unknown before it runs.
fn codex(src: &Sources<'_>) -> StartDefaults {
    let path = src.harness_dir(Harness::Codex).join("config.toml");
    let config: Option<toml::Table> = read_settings(&path).and_then(|t| t.parse().ok());
    let key = |k: &str| {
        config
            .as_ref()?
            .get(k)?
            .as_str()
            .filter(|v| !v.is_empty())
            .and_then(set)
    };
    StartDefaults {
        auto_disabled: false,
        model: key("model"),
        listed_model: None,
        mode: None,
        effort: key("model_reasoning_effort"),
        others: Vec::new(),
        picked: None,
    }
}

/// Pi: `defaultProvider`, `defaultModel` and `defaultThinkingLevel` of `settings.json` in
/// its agent directory (`PI_CODING_AGENT_DIR`, else `~/.pi/agent`), with
/// the project's `.pi/settings.json` over it. Its thinking level falls
/// back on `medium`.
fn pi(src: &Sources<'_>) -> StartDefaults {
    let layers: Vec<Value> = [
        src.harness_dir(Harness::Pi).join("settings.json"),
        src.cwd.join(".pi").join("settings.json"),
    ]
    .iter()
    .filter_map(|p| read_json(p))
    .collect();
    // As Pi names a model it switches to and lists: `<provider>/<ID>`,
    // where the settings give the provider.
    let model = last_str(&layers, &["defaultModel"]).map(|model| {
        match last_str(&layers, &["defaultProvider"]) {
            Some(provider) if !model.starts_with(&format!("{provider}/")) => {
                format!("{provider}/{model}")
            }
            _ => model.to_owned(),
        }
    });
    StartDefaults {
        auto_disabled: false,
        model: model.as_deref().and_then(set),
        mode: None,
        listed_model: None,
        effort: Some(
            last_str(&layers, &["defaultThinkingLevel"])
                .and_then(set)
                .unwrap_or(Preset::Fallback {
                    value: "medium".to_owned(),
                }),
        ),
        others: Vec::new(),
        picked: None,
    }
}

/// agy: its picker's last choice, the `model` of
/// `~/.gemini/antigravity-cli/settings.json`, a model and thinking level
/// in one name such as "Gemini 4 Neon (Medium)": the model by its name,
/// which its listed models find, and the level as the effort.
fn agy(src: &Sources<'_>) -> StartDefaults {
    let path = src.harness_dir(Harness::Agy).join("settings.json");
    let layers: Vec<Value> = read_json(&path).into_iter().collect();
    let (model, effort) = match last_str(&layers, &["model"]) {
        Some(name) => {
            let (model, effort) = chasm_agy::models::split_name(name);
            (Some(model), effort)
        }
        None => (None, None),
    };
    StartDefaults {
        auto_disabled: false,
        model: model.and_then(set),
        listed_model: None,
        mode: None,
        effort: effort.as_deref().and_then(set),
        others: Vec::new(),
        picked: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_claude_config_is_never_named() {
        let mut env = HashMap::from([("CLAUDE_CONFIG_DIR".to_owned(), "/x".to_owned())]);
        set_claude_config(&mut env, Path::new("/h"), "/h/.claude/".to_owned());
        assert!(!env.contains_key("CLAUDE_CONFIG_DIR"));
        set_claude_config(&mut env, Path::new("/h"), "/h/.claude-work".to_owned());
        assert_eq!(env["CLAUDE_CONFIG_DIR"], "/h/.claude-work");
    }

    /// A home and a session directory, both empty, and an environment.
    struct Fixture {
        home: tempfile::TempDir,
        cwd: tempfile::TempDir,
        env: HashMap<String, String>,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                home: tempfile::tempdir().unwrap(),
                cwd: tempfile::tempdir().unwrap(),
                env: HashMap::new(),
            }
        }

        fn write(&self, under_home: bool, path: &str, text: &str) {
            let root = if under_home { &self.home } else { &self.cwd };
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn env(mut self, key: &str, value: &str) -> Self {
            self.env.insert(key.into(), value.into());
            self
        }

        fn resolve(&self, harness: Harness, model: Option<&str>) -> StartDefaults {
            let src = Sources {
                env: &self.env,
                home: self.home.path(),
                cwd: self.cwd.path(),
            };
            resolve(harness, &src, model)
        }
    }

    fn set(v: &str) -> Option<Preset> {
        super::set(v)
    }

    #[test]
    fn disabled_auto_cannot_be_the_start_mode() {
        let f = Fixture::new();
        f.write(
            true,
            ".claude/settings.json",
            r#"{"permissions":{"defaultMode":"auto","disableAutoMode":"disable"}}"#,
        );
        let defaults = f.resolve(Harness::Claude, None);
        assert!(defaults.auto_disabled);
        assert_eq!(defaults.mode, None);
    }

    #[test]
    fn claude_reads_its_settings_project_over_user_and_env_over_both() {
        let f = Fixture::new();
        assert_eq!(f.resolve(Harness::Claude, None), StartDefaults::default());
        f.write(
            true,
            ".claude/settings.json",
            r#"{"model": "opus", "effortLevel": "high",
                "permissions": {"defaultMode": "acceptEdits"}}"#,
        );
        let d = f.resolve(Harness::Claude, None);
        assert_eq!(d.model, set("opus"));
        // Claude keeps the user's effort per model, not over all of them.
        assert_eq!(d.effort, None);
        assert_eq!(d.mode, set("acceptEdits"));

        f.write(
            false,
            ".claude/settings.json",
            r#"{"model": "sonnet", "effortLevel": "high"}"#,
        );
        f.write(
            false,
            ".claude/settings.local.json",
            r#"{"permissions": {"defaultMode": "plan"}}"#,
        );
        let d = f.resolve(Harness::Claude, None);
        assert_eq!(d.model, set("sonnet"));
        assert_eq!(d.mode, set("plan"));
        assert_eq!(d.effort, set("high"));

        // Only the user's settings may enable Auto or bypass permissions.
        f.write(
            false,
            ".claude/settings.local.json",
            r#"{"permissions": {"defaultMode": "auto"}}"#,
        );
        assert_eq!(f.resolve(Harness::Claude, None).mode, set("acceptEdits"));
        f.write(
            false,
            ".claude/settings.local.json",
            r#"{"permissions": {"defaultMode": "bypassPermissions"}}"#,
        );
        assert_eq!(f.resolve(Harness::Claude, None).mode, set("acceptEdits"));
        f.write(
            true,
            ".claude/settings.json",
            r#"{"permissions": {"defaultMode": "auto"}}"#,
        );
        assert_eq!(f.resolve(Harness::Claude, None).mode, set("auto"));
        f.write(
            true,
            ".claude/settings.json",
            r#"{"permissions": {"defaultMode": "bypassPermissions"}}"#,
        );
        assert_eq!(
            f.resolve(Harness::Claude, None).mode,
            set("bypassPermissions")
        );
        f.write(
            true,
            ".claude/settings.json",
            r#"{"model": "opus", "effortLevel": "high",
                "permissions": {"defaultMode": "acceptEdits"}}"#,
        );
        f.write(
            false,
            ".claude/settings.local.json",
            r#"{"permissions": {"defaultMode": "plan"}}"#,
        );

        let f = f.env("ANTHROPIC_MODEL", "haiku");
        assert_eq!(f.resolve(Harness::Claude, None).model, set("haiku"));
        let f = f.env("ANTHROPIC_DEFAULT_HAIKU_MODEL", "claude-haiku-5-5");
        assert_eq!(
            f.resolve(Harness::Claude, None).model,
            set("claude-haiku-5-5")
        );
    }

    #[test]
    fn claude_takes_the_effort_set_for_the_model_it_starts_with() {
        let f = Fixture::new();
        f.write(
            true,
            ".claude/settings.json",
            r#"{"model": "opus", "effortLevel": "medium",
                "modelSettings": {"claude-opus-5-5": {"effortLevel": "max"},
                                  "sonnet": {"effortLevel": "low"}}}"#,
        );
        assert_eq!(f.resolve(Harness::Claude, None).effort, set("max"));
        // A model chosen in chasm takes its own; the user's `effortLevel`
        // is no model's.
        assert_eq!(
            f.resolve(Harness::Claude, Some("sonnet")).effort,
            set("low")
        );
        assert_eq!(f.resolve(Harness::Claude, Some("haiku")).effort, None);
        // Another version of the family isn't the model; a blank level
        // sets nothing.
        f.write(
            false,
            ".claude/settings.json",
            r#"{"modelSettings": {"claude-opus-4-8": {"effortLevel": "low"},
                                  "claude-haiku-5-5": {"effortLevel": ""}}}"#,
        );
        assert_eq!(f.resolve(Harness::Claude, None).effort, set("max"));
        assert_eq!(f.resolve(Harness::Claude, Some("haiku")).effort, None);
    }

    /// As Claude Code 2.1.325 answers `get_settings` for these files.
    #[test]
    fn claude_takes_the_first_settings_naming_an_effort_and_the_env_over_all() {
        let f = Fixture::new();
        f.write(
            true,
            ".claude/settings.json",
            r#"{"modelSettings": {"opus": {"effortLevel": "xhigh"}}}"#,
        );
        f.write(
            false,
            ".claude/settings.json",
            r#"{"modelSettings": {"sonnet": {"effortLevel": "low"}}}"#,
        );
        let opus = |f: &Fixture| f.resolve(Harness::Claude, Some("claude-opus-5-5")).effort;
        // A project's setting for another model leaves the user's.
        assert_eq!(opus(&f), set("xhigh"));
        // A project's `effortLevel` is over the user's setting per model.
        f.write(false, ".claude/settings.json", r#"{"effortLevel": "low"}"#);
        assert_eq!(opus(&f), set("low"));
        // Within a file, the model's own is over `effortLevel`.
        f.write(
            false,
            ".claude/settings.json",
            r#"{"effortLevel": "high", "modelSettings": {"opus": {"effortLevel": "low"}}}"#,
        );
        assert_eq!(opus(&f), set("low"));
        // The local file is over the shared one.
        f.write(
            false,
            ".claude/settings.local.json",
            r#"{"effortLevel": "xhigh"}"#,
        );
        assert_eq!(opus(&f), set("xhigh"));
        let f = f.env("CLAUDE_CODE_EFFORT_LEVEL", "High");
        assert_eq!(opus(&f), set("high"));
        // `auto` leaves it to the model, which isn't known here.
        let f = f.env("CLAUDE_CODE_EFFORT_LEVEL", "auto");
        assert_eq!(opus(&f), None);
    }

    #[test]
    fn claude_finds_its_settings_in_claude_config_dir() {
        let f = Fixture::new();
        f.write(true, "elsewhere/settings.json", r#"{"model": "fable"}"#);
        f.write(true, ".claude/settings.json", r#"{"model": "opus"}"#);
        let dir = f.home.path().join("elsewhere");
        let f = f.env("CLAUDE_CONFIG_DIR", dir.to_str().unwrap());
        assert_eq!(f.resolve(Harness::Claude, None).model, set("fable"));
    }

    #[test]
    fn a_broken_settings_file_is_passed_over() {
        let f = Fixture::new();
        f.write(true, ".claude/settings.json", r#"{"model": "opus"}"#);
        f.write(false, ".claude/settings.json", "{not json");
        assert_eq!(f.resolve(Harness::Claude, None).model, set("opus"));
        f.write(true, ".codex/config.toml", "model = [");
        assert_eq!(f.resolve(Harness::Codex, None), StartDefaults::default());
    }

    #[test]
    fn codex_reads_config_toml_in_codex_home() {
        let f = Fixture::new();
        assert_eq!(f.resolve(Harness::Codex, None), StartDefaults::default());
        f.write(
            true,
            ".codex/config.toml",
            "model = \"gpt-6-astra\"\nmodel_reasoning_effort = \"xhigh\"\n\n[projects.\"/x\"]\ntrust_level = \"trusted\"\n",
        );
        let d = f.resolve(Harness::Codex, None);
        assert_eq!(d.model, set("gpt-6-astra"));
        assert_eq!(d.effort, set("xhigh"));
        assert_eq!(d.mode, None);
        f.write(true, "ch/config.toml", "model = \"gpt-6.2-sol\"\n");
        let dir = f.home.path().join("ch");
        let f = f.env("CODEX_HOME", dir.to_str().unwrap());
        let d = f.resolve(Harness::Codex, None);
        assert_eq!(d.model, set("gpt-6.2-sol"));
        assert_eq!(d.effort, None);
    }

    #[test]
    fn pi_reads_its_agent_settings_under_the_projects() {
        let f = Fixture::new();
        let d = f.resolve(Harness::Pi, None);
        assert_eq!(d.model, None);
        assert_eq!(
            d.effort,
            Some(Preset::Fallback {
                value: "medium".into()
            })
        );
        f.write(
            true,
            ".pi/agent/settings.json",
            r#"{"defaultProvider": "openai-codex", "defaultModel": "gpt-6.2-astra",
                "defaultThinkingLevel": "high"}"#,
        );
        let d = f.resolve(Harness::Pi, None);
        assert_eq!(d.model, set("openai-codex/gpt-6.2-astra"));
        assert_eq!(d.effort, set("high"));
        f.write(
            false,
            ".pi/settings.json",
            r#"{"defaultModel": "claude-opus-5-5"}"#,
        );
        // Pi reads the settings as one: the project's model under the
        // user's provider.
        assert_eq!(
            f.resolve(Harness::Pi, None).model,
            set("openai-codex/claude-opus-5-5")
        );
        f.write(
            true,
            "pa/settings.json",
            r#"{"defaultThinkingLevel": "low"}"#,
        );
        let dir = f.home.path().join("pa");
        let f = f.env("PI_CODING_AGENT_DIR", dir.to_str().unwrap());
        assert_eq!(f.resolve(Harness::Pi, None).effort, set("low"));
    }

    #[test]
    fn agy_reads_its_pickers_last_choice() {
        let f = Fixture::new();
        assert_eq!(f.resolve(Harness::Agy, None), StartDefaults::default());
        f.write(
            true,
            ".gemini/antigravity-cli/settings.json",
            r#"{"model": "Gemini 4 Neon (Medium)"}"#,
        );
        let d = f.resolve(Harness::Agy, None);
        assert_eq!(d.model, set("Gemini 4 Neon"));
        assert_eq!(d.effort, set("medium"));
        f.write(
            true,
            ".gemini/antigravity-cli/settings.json",
            r#"{"model": "Orchestrator (Neon)"}"#,
        );
        let d = f.resolve(Harness::Agy, None);
        assert_eq!(d.model, set("Orchestrator (Neon)"));
        assert_eq!(d.effort, None);
    }
}
