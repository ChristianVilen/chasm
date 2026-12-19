//! `profiles`: sets of accounts, each the harness directories and
//! credentials the agents, shells and hooks of its projects start with.
//!
//! No `profiles` section is one implicit profile, [`IMPLICIT`], whose
//! children take chasmd's own environment.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use chasm_model::Harness;

use crate::yaml::{Entry, Kind, Node};
use crate::{Diagnostic, Merge, boolean, expand_home, scalar};

/// The id of the one profile there is without a `profiles` section.
pub const IMPLICIT: &str = "default";

/// Colours given to profiles that don't name one, in order.
const COLORS: [&str; 6] = [
    "#7aa2f7", "#5cc8dc", "#e0af68", "#bb9af7", "#9ece6a", "#f7768e",
];

/// The variables a profile has keys for, which its `env` can't set.
const DIR_VARS: [(&str, &str); 4] = [
    (Harness::CLAUDE_CONFIG_ENV, "claude_dir"),
    (Harness::PI_CONFIG_ENV, "pi_dir"),
    (Harness::CODEX_CONFIG_ENV, "codex_dir"),
    ("GH_CONFIG_DIR", "gh_config_dir"),
];

/// One profile of `profiles`.
#[derive(Clone, PartialEq, Eq)]
pub struct Profile {
    /// Its key under `profiles`, what sessions and projects record.
    pub id: String,
    /// `label`: its name on screen. Default: the id, capitalized.
    pub label: String,
    /// `color`: `#rrggbb`. Default: one of a few, by position.
    pub color: String,
    /// `roots`: the directories whose projects are this profile's; the
    /// longest that holds a project wins.
    pub roots: Vec<PathBuf>,
    /// `claude_dir`: Claude's `CLAUDE_CONFIG_DIR`. Default `~/.claude`.
    pub claude_dir: PathBuf,
    /// `pi_dir`: Pi's `PI_CODING_AGENT_DIR`. Default `~/.pi/agent`.
    pub pi_dir: PathBuf,
    /// `codex_dir`: Codex's `CODEX_HOME`. Default `~/.codex`.
    pub codex_dir: PathBuf,
    /// `gh_config_dir`: gh's `GH_CONFIG_DIR`. Default: gh's own, which
    /// every profile shares; gh picks the login by host.
    pub gh_config_dir: Option<PathBuf>,
    /// `env`: variables set on every child, over everything else, such as
    /// an API key. The only way a credential reaches a child.
    pub env: BTreeMap<String, String>,
    /// `codex`: whether Codex can run, for a profile with no Codex
    /// account. Default true.
    pub codex: bool,
    /// `agy`: whether agy can run. It has one login for every profile.
    /// Default true.
    pub agy: bool,
    /// Whether this profile can start OpenCode. Defaults to true.
    pub opencode: bool,
    /// `default: true`: the profile a directory outside every profile's
    /// roots is offered in first, and the one shown at first.
    pub default: bool,
}

/// Names `env`'s variables but not their values, which may be keys.
impl fmt::Debug for Profile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Profile")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("color", &self.color)
            .field("roots", &self.roots)
            .field("claude_dir", &self.claude_dir)
            .field("pi_dir", &self.pi_dir)
            .field("codex_dir", &self.codex_dir)
            .field("gh_config_dir", &self.gh_config_dir)
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .field("codex", &self.codex)
            .field("agy", &self.agy)
            .field("opencode", &self.opencode)
            .field("default", &self.default)
            .finish()
    }
}

impl Profile {
    /// The settings `id` has with nothing set.
    pub fn new(id: &str, home: &Path) -> Self {
        let mut label: Vec<char> = id.chars().collect();
        if let Some(first) = label.first_mut() {
            *first = first.to_ascii_uppercase();
        }
        Self {
            id: id.to_owned(),
            label: label.into_iter().collect(),
            color: COLORS[0].to_owned(),
            roots: Vec::new(),
            claude_dir: Harness::Claude.default_config_dir(home),
            pi_dir: Harness::Pi.default_config_dir(home),
            codex_dir: Harness::Codex.default_config_dir(home),
            gh_config_dir: None,
            env: BTreeMap::new(),
            codex: true,
            agy: true,
            opencode: true,
            default: false,
        }
    }

    /// Each directory of this profile with the key that sets it; none for
    /// Codex when it's off.
    pub fn dirs(&self) -> impl Iterator<Item = (&'static str, &Path)> {
        [
            ("claude_dir", Some(&self.claude_dir)),
            ("pi_dir", Some(&self.pi_dir)),
            ("codex_dir", self.codex.then_some(&self.codex_dir)),
            ("gh_config_dir", self.gh_config_dir.as_ref()),
        ]
        .into_iter()
        .filter_map(|(key, dir)| Some((key, dir?.as_path())))
    }
}

/// The IDs of the profiles a config's `profiles` sets: just [`IMPLICIT`]
/// without profiles.
pub fn profile_ids(profiles: Option<&[Profile]>) -> std::collections::BTreeSet<String> {
    match profiles {
        None => std::collections::BTreeSet::from([IMPLICIT.to_owned()]),
        Some(profiles) => profiles.iter().map(|p| p.id.clone()).collect(),
    }
}

/// The profile of `profiles` shown at first: the one with `default: true`.
pub fn default_profile(profiles: &[Profile]) -> Option<&Profile> {
    profiles.iter().find(|p| p.default).or(profiles.first())
}

/// Where the profiles in force were written, for the checks made once
/// every layer is read.
#[derive(Default)]
pub(crate) struct ProfileLines {
    label: String,
    /// The `profiles` key's line.
    line: u32,
    /// Each profile's line and those of the keys it set, by id.
    profiles: BTreeMap<String, (u32, BTreeMap<String, u32>)>,
}

impl Merge<'_> {
    /// Applies a `profiles` mapping. It replaces any read before it, so a
    /// channel's entry is the whole set. A profile with an error is left
    /// out, never half read: it could start an agent with the wrong
    /// account. With every profile left out there are none, not the
    /// implicit one, so nothing starts with chasmd's own credentials.
    pub(crate) fn profiles(&mut self, line: u32, entries: &[Entry], label: &str) {
        let mut profiles: Vec<Profile> = Vec::new();
        let mut lines = ProfileLines {
            label: label.to_owned(),
            line,
            profiles: BTreeMap::new(),
        };
        for (index, entry) in entries.iter().enumerate() {
            let shown = format!("{label}.{}", entry.key);
            let fields: &[Entry] = match &entry.value.kind {
                Kind::Map(fields) => fields,
                _ if entry.value.is_null() => &[],
                _ => {
                    self.error_at(
                        entry.value.line,
                        &shown,
                        format!("expected a mapping, not {}", entry.value.kind_name()),
                    );
                    continue;
                }
            };
            if !crate::sections::valid_name(&entry.key) {
                self.error_at(
                    entry.line,
                    &shown,
                    "a profile's id is letters, digits, - and _".to_owned(),
                );
                continue;
            }
            if profiles.iter().any(|p| p.id == entry.key) {
                self.error_at(
                    entry.line,
                    &shown,
                    "is a profile already; the first one is used".to_owned(),
                );
                continue;
            }
            let mut profile = Profile::new(&entry.key, self.home);
            profile.color = COLORS[index % COLORS.len()].to_owned();
            if self.profile(&mut profile, fields, &shown) {
                let set = fields.iter().map(|f| (f.key.clone(), f.line)).collect();
                lines.profiles.insert(profile.id.clone(), (entry.line, set));
                profiles.push(profile);
            } else {
                self.error_at(
                    entry.line,
                    &shown,
                    "this profile isn't applied until its errors are fixed".to_owned(),
                );
            }
        }
        let defaults: Vec<usize> = (0..profiles.len())
            .filter(|i| profiles[*i].default)
            .collect();
        if let [first, more @ ..] = defaults.as_slice() {
            for i in more {
                let line = lines.profiles[&profiles[*i].id].0;
                self.error_at(
                    line,
                    &format!("{label}.{}.default", profiles[*i].id),
                    format!(
                        "only one profile can have default: true; {} has it",
                        profiles[*first].id
                    ),
                );
            }
            for (i, p) in profiles.iter_mut().enumerate() {
                p.default = i == *first;
            }
        }
        self.config.profiles = Some(profiles);
        self.profile_lines = lines;
    }

    /// Checks the profiles in force, once every layer is read: a missing
    /// default, directories set that don't exist, and directories two
    /// profiles share.
    pub(crate) fn check_profiles(&mut self) {
        let Some(profiles) = self.config.profiles.as_mut() else {
            return;
        };
        let lines = std::mem::take(&mut self.profile_lines);
        let mut found = Vec::new();
        if !profiles.iter().any(|p| p.default) {
            if profiles.len() > 1 {
                found.push(Diagnostic::warning(
                    lines.line,
                    &lines.label,
                    format!(
                        "no profile has default: true; {} is the default",
                        profiles[0].id
                    ),
                ));
            }
            if let Some(first) = profiles.first_mut() {
                first.default = true;
            }
        }
        let profiles = self.config.profiles.as_deref().unwrap_or_default();
        let mut owners: BTreeMap<(&str, &Path), &str> = BTreeMap::new();
        for profile in profiles {
            let (line, set) = &lines.profiles[&profile.id];
            let at = |key: &str| set.get(key).copied().unwrap_or(*line);
            let shown = |key: &str| format!("{}.{}.{key}", lines.label, profile.id);
            for (key, dir) in profile.dirs() {
                // gh picks the login by host, so one gh config serves all.
                if key != "gh_config_dir"
                    && let Some(owner) = owners.insert((key, dir), &profile.id)
                {
                    owners.insert((key, dir), owner);
                    found.push(Diagnostic::warning(
                        at(key),
                        &shown(key),
                        format!(
                            "{} is {owner}'s too; its sessions are listed in {owner}",
                            dir.display()
                        ),
                    ));
                }
                // An unset directory that is missing is a harness not
                // used; chasm says so only where it would start it.
                if set.contains_key(key) && !dir.is_dir() {
                    found.push(Diagnostic::warning(
                        at(key),
                        &shown(key),
                        format!(
                            "{} doesn't exist; sign in there once, chasm doesn't create it",
                            dir.display()
                        ),
                    ));
                }
            }
        }
        self.diagnostics.extend(found);
    }

    /// Reads a profile's `fields` into `profile`; false if one is wrong.
    fn profile(&mut self, profile: &mut Profile, fields: &[Entry], label: &str) -> bool {
        let mut ok = true;
        for field in fields {
            let shown = format!("{label}.{}", field.key);
            let value = &field.value;
            if value.is_null() {
                continue;
            }
            let home = self.home;
            let result: Result<(), String> = match field.key.as_str() {
                "label" => scalar(value, "a label").and_then(|text| {
                    let text = text.trim();
                    if text.is_empty() {
                        return Err("expected a label, not an empty string".to_owned());
                    }
                    profile.label = text.to_owned();
                    Ok(())
                }),
                "color" => scalar(value, "a colour like #7aa2f7").and_then(|text| {
                    let text = text.trim();
                    let hex = text.strip_prefix('#').unwrap_or("");
                    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return Err(format!("expected a colour like #7aa2f7, not {text:?}"));
                    }
                    profile.color = text.to_ascii_lowercase();
                    Ok(())
                }),
                "roots" => crate::directories(value, home).map(|roots| profile.roots = roots),
                "claude_dir" => directory(value, home).map(|d| profile.claude_dir = d),
                "pi_dir" => directory(value, home).map(|d| profile.pi_dir = d),
                "codex_dir" => directory(value, home).map(|d| profile.codex_dir = d),
                "gh_config_dir" => directory(value, home).map(|d| profile.gh_config_dir = Some(d)),
                "env" => match self.env(value, &shown) {
                    Some(env) => {
                        profile.env = env;
                        Ok(())
                    }
                    None => {
                        ok = false;
                        continue;
                    }
                },
                "codex" => boolean(value).map(|on| profile.codex = on),
                "opencode" => boolean(value).map(|on| profile.opencode = on),
                "agy" => boolean(value).map(|on| profile.agy = on),
                "default" => boolean(value).map(|on| profile.default = on),
                // A misspelt directory would quietly be the default one,
                // another account's.
                _ => Err("unknown key".to_owned()),
            };
            if let Err(message) = result {
                self.error_at(value.line, &shown, message);
                ok = false;
            }
        }
        ok
    }

    /// A mapping of variable names to values; `None` if one is wrong,
    /// each named in a diagnostic without its value.
    fn env(&mut self, node: &Node, label: &str) -> Option<BTreeMap<String, String>> {
        let Kind::Map(entries) = &node.kind else {
            self.error_at(
                node.line,
                label,
                format!("expected a mapping of variables, not {}", node.kind_name()),
            );
            return None;
        };
        let mut env = BTreeMap::new();
        let mut ok = true;
        for entry in entries {
            let name = entry.key.as_str();
            let shown = format!("{label}.{name}");
            let valid = name.bytes().next().is_some_and(|b| !b.is_ascii_digit())
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
            let value = if entry.value.is_null() {
                Ok(String::new())
            } else {
                scalar(&entry.value, "a value")
            };
            let checked = if !valid {
                Err("isn't a variable name".to_owned())
            } else if let Some((_, key)) = DIR_VARS.iter().find(|(var, _)| *var == name) {
                Err(format!("is set with the profile's {key}"))
            } else if name.starts_with("CHASM_") {
                Err("is chasm's own".to_owned())
            } else {
                value.and_then(|value| match value.contains('\0') {
                    true => Err("a variable can't hold a NUL".to_owned()),
                    false => Ok(value),
                })
            };
            match checked {
                Ok(value) => {
                    env.insert(name.to_owned(), value);
                }
                Err(message) => {
                    self.error_at(entry.line, &shown, message);
                    ok = false;
                }
            }
        }
        ok.then_some(env)
    }

    fn error_at(&mut self, line: u32, key: &str, message: String) {
        self.diagnostics
            .push(Diagnostic::error(Some(line), Some(key.to_owned()), message));
    }
}

/// An absolute directory, `~` standing for the home directory.
fn directory(node: &Node, home: &Path) -> Result<PathBuf, String> {
    let text = scalar(node, "a directory")?;
    let path = expand_home(text.trim(), home);
    if !path.is_absolute() {
        return Err(format!("expected an absolute directory, not {text:?}"));
    }
    Ok(path)
}
