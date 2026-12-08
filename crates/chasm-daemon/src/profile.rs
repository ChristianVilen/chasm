//! Profiles as chasmd uses them: the accounts a child starts with.
//!
//! A [`Profile`] is resolved from the config in force. Without a
//! `profiles` section there is one implicit profile, whose children take
//! chasmd's own environment, as a single-account chasm always did. A
//! configured profile sets the harness directories of every child it
//! starts and passes none of chasmd's own credentials: only those its
//! `env` sets.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use chasm_config::Config;
use chasm_model::Harness;

/// A profile resolved from the config in force.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Profile {
    /// What sessions and projects record.
    pub id: String,
    /// `None` for the implicit profile.
    configured: Option<chasm_config::Profile>,
}

/// By id: equal profiles have equal ids.
impl std::hash::Hash for Profile {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

impl Profile {
    /// The implicit profile: chasmd's own environment.
    pub fn implicit() -> Self {
        Self {
            id: chasm_config::IMPLICIT_PROFILE.to_owned(),
            configured: None,
        }
    }

    /// The configured profile `profile`.
    #[cfg(test)]
    pub fn configured(profile: chasm_config::Profile) -> Self {
        Self {
            id: profile.id.clone(),
            configured: Some(profile),
        }
    }

    /// Profile `id` of `config`.
    pub fn resolve(config: &Config, id: &str) -> Result<Self, String> {
        match &config.profiles {
            None if id == chasm_config::IMPLICIT_PROFILE => Ok(Self::implicit()),
            None => Err(format!(
                "profile {id:?} isn't configured; config.yaml has no profiles"
            )),
            Some(profiles) => profiles
                .iter()
                .find(|p| p.id == id)
                .map(|p| Self {
                    id: p.id.clone(),
                    configured: Some(p.clone()),
                })
                .ok_or_else(|| format!("profile {id:?} isn't in config.yaml's profiles")),
        }
    }

    /// The default profile of `config`.
    pub fn default_of(config: &Config) -> Result<Self, String> {
        match &config.profiles {
            None => Ok(Self::implicit()),
            Some(profiles) => chasm_config::default_profile(profiles)
                .map(|p| Self {
                    id: p.id.clone(),
                    configured: Some(p.clone()),
                })
                .ok_or_else(|| {
                    "no profile in config.yaml can be used; `chasm config check` says why".to_owned()
                }),
        }
    }

    /// Whether this is a profile of a `profiles` section.
    pub fn is_configured(&self) -> bool {
        self.configured.is_some()
    }

    /// Variables this profile sets on every child, over chasmd's: the
    /// harness directories, [`PROFILE_ENV`], then its `env`.
    pub fn overlay(&self) -> BTreeMap<String, String> {
        let Some(p) = &self.configured else {
            return BTreeMap::new();
        };
        let mut env = BTreeMap::new();
        let mut dir = |key: &str, dir: &Path| {
            env.insert(key.to_owned(), dir.to_string_lossy().into_owned());
        };
        dir("CLAUDE_CONFIG_DIR", &p.claude_dir);
        dir("PI_CODING_AGENT_DIR", &p.pi_dir);
        dir("CODEX_HOME", &p.codex_dir);
        if let Some(gh) = &p.gh_config_dir {
            dir("GH_CONFIG_DIR", gh);
        }
        env.insert(PROFILE_ENV.to_owned(), p.id.clone());
        env.extend(p.env.clone());
        env
    }

    /// Where the harnesses of this profile's children keep their files:
    /// `HOME` and the harness directory variables as a child has them,
    /// for what reads those files from chasmd ([`crate::slash::disk`]).
    pub fn harness_env(&self) -> BTreeMap<String, String> {
        let mut env: BTreeMap<String, String> = HARNESS_VARS
            .iter()
            .filter(|key| **key == "HOME" || !self.is_configured())
            .filter_map(|key| Some(((*key).to_owned(), std::env::var(key).ok()?)))
            .collect();
        env.extend(
            self.overlay()
                .into_iter()
                .filter(|(key, _)| HARNESS_VARS.contains(&key.as_str())),
        );
        env
    }

    /// The directory `gh` run in this profile keeps its configuration in,
    /// where chasmd's own `gh` doesn't: `GH_CONFIG_DIR`, else under
    /// `XDG_CONFIG_HOME` or `HOME`, as the profile sets them.
    fn gh_dir(&self) -> Option<PathBuf> {
        let p = self.configured.as_ref()?;
        let set = |key: &str| p.env.get(key).filter(|v| !v.is_empty()).map(PathBuf::from);
        set("GH_CONFIG_DIR")
            .or_else(|| p.gh_config_dir.clone())
            .or_else(|| set("XDG_CONFIG_HOME").map(|d| d.join("gh")))
            .or_else(|| set("HOME").map(|h| h.join(".config/gh")))
    }

    /// Claude's configuration directory in this profile.
    pub fn claude_dir(&self) -> PathBuf {
        crate::slash::disk::claude_config(&self.harness_env())
    }

    /// Whether `key` is a variable this profile's `env` sets: kept out of
    /// a run's durable intent, whatever its name, as it may be a key.
    pub fn sets(&self, key: &str) -> bool {
        self.configured
            .as_ref()
            .is_some_and(|p| p.env.contains_key(key))
    }

    /// Why this profile can't start `harness`: agy turned off, or the
    /// directory it would run the harness with missing, which chasm never
    /// creates so that a typo doesn't look like a lost login. The
    /// implicit profile has no such reason.
    pub fn unavailable(&self, harness: Harness) -> Option<String> {
        let p = self.configured.as_ref()?;
        let dir: &PathBuf = match harness {
            Harness::Agy if !p.agy => {
                return Some(format!("agy is off in the {} profile", p.label));
            }
            Harness::Agy => return None,
            Harness::Claude => &p.claude_dir,
            Harness::Pi => &p.pi_dir,
            Harness::Codex => &p.codex_dir,
        };
        (!dir.is_dir()).then(|| {
            format!(
                "{}: {} doesn't exist; sign in there once for the {} profile",
                harness.display_name(),
                tilde(dir),
                p.label
            )
        })
    }
}

/// The profile of session `session`, read from `db`: the one it was
/// started in, whose accounts its runs use. A session chasm doesn't know
/// yet is in the default profile.
pub(crate) fn of_session(
    db: &rusqlite::Connection,
    config: &Config,
    session: &str,
) -> Result<Profile, String> {
    use rusqlite::OptionalExtension;
    let id: Option<String> = db
        .query_row(
            "SELECT profile_id FROM sessions WHERE session_id = ?1",
            [session],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| format!("cannot read the session's profile: {e}"))?;
    match id {
        Some(id) => Profile::resolve(config, &id),
        None => Profile::default_of(config),
    }
}

/// [`of_session`] in chasmd's database and config.
pub(crate) fn of_session_now(shared: &crate::Shared, session: &str) -> Result<Profile, String> {
    let config = shared.settings.config();
    of_session(&shared.db(), &config, session)
}

/// Where the harness of run `run` of `session` keeps its files, as it
/// was started: the harness directory variables of its intent, so a
/// profile edited since doesn't move them. Else, for a run with no
/// intent, the session's profile's ([`Profile::harness_env`]).
pub(crate) fn run_harness_env(
    db: &rusqlite::Connection,
    source: &dyn crate::source::RunSource,
    session: &str,
    run: chasm_model::RunSeq,
) -> Result<BTreeMap<String, String>, String> {
    if let Ok(Some(intent)) = source.intent(session, run) {
        return Ok(intent
            .env
            .into_iter()
            .filter(|(key, _)| HARNESS_VARS.contains(&key.as_str()))
            .collect());
    }
    Ok(of_session(db, &current_config(), session)?.harness_env())
}

/// The profile of project `project`, whose agents, shells, hooks and
/// `gh` runs use its accounts.
pub(crate) fn of_project(
    shared: &crate::Shared,
    project: &chasm_protocol::ProjectId,
) -> Result<Profile, String> {
    of_project_in(&shared.db(), &shared.settings.config(), project)
}

/// [`of_project`], read from `db` in `config`.
pub(crate) fn of_project_in(
    _db: &rusqlite::Connection,
    config: &Config,
    _project: &chasm_protocol::ProjectId,
) -> Result<Profile, String> {
    Profile::default_of(config)
}

/// The config in force, as last read, for what resolves a profile
/// without chasmd's [`Settings`](crate::config::Settings) at hand.
static CURRENT: RwLock<Option<Arc<Config>>> = RwLock::new(None);

/// Notes `config`, now in force ([`current_config`]).
/// Learns the GitHub Enterprise hosts of each profile's `gh`, which
/// chasmd's own configuration may not know.
pub(crate) fn note_config(config: &Arc<Config>) {
    *CURRENT.write().unwrap() = Some(config.clone());
    for p in config.profiles.iter().flatten() {
        let profile = Profile {
            id: p.id.clone(),
            configured: Some(p.clone()),
        };
        if let Some(dir) = profile.gh_dir() {
            chasm_catalog::github::learn_config_hosts(&dir);
        }
        if let Some(host) = p.env.get("GH_HOST") {
            chasm_catalog::github::learn_host(host);
        }
    }
}

/// The config in force, or the defaults before one is read.
pub(crate) fn current_config() -> Arc<Config> {
    CURRENT.read().unwrap().clone().unwrap_or_default()
}

/// Whether the config in force has a `profiles` section: then nothing
/// chasmd starts takes its own credentials.
pub(crate) fn configured_now() -> bool {
    current_config().profiles.is_some()
}

/// The profile a new session or terminal in `dir` starts in.
pub(crate) fn for_new(shared: &crate::Shared, _dir: &Path) -> Result<Profile, String> {
    Profile::default_of(&shared.settings.config())
}

/// What says where a harness keeps its files.
const HARNESS_VARS: &[&str] = &[
    "HOME",
    "CLAUDE_CONFIG_DIR",
    "PI_CODING_AGENT_DIR",
    "PI_CODING_AGENT_SESSION_DIR",
    "CODEX_HOME",
];

/// Names, in the environment of every child of a configured profile, the
/// profile, for a shell's rc files to branch on.
pub const PROFILE_ENV: &str = "CHASM_PROFILE";

/// `path` with the home directory written `~`.
fn tilde(path: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match home.as_deref().and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A configured profile `id` whose directories are under `home`, made
    /// if `make`.
    pub(crate) fn profile(id: &str, home: &Path, make: bool) -> chasm_config::Profile {
        let mut p = chasm_config::Profile::new(id, home);
        p.claude_dir = home.join(format!(".claude-{id}"));
        p.pi_dir = home.join(format!(".pi-{id}/agent"));
        p.codex_dir = home.join(format!(".codex-{id}"));
        if make {
            for dir in [&p.claude_dir, &p.pi_dir, &p.codex_dir] {
                std::fs::create_dir_all(dir).unwrap();
            }
        }
        p
    }

    #[test]
    fn without_profiles_only_the_implicit_one_resolves() {
        let config = Config::default();
        assert_eq!(Profile::default_of(&config).unwrap(), Profile::implicit());
        assert_eq!(
            Profile::resolve(&config, "default").unwrap(),
            Profile::implicit()
        );
        assert!(Profile::resolve(&config, "work").is_err());
        assert!(Profile::implicit().overlay().is_empty());
    }

    #[test]
    fn configured_profiles_resolve_by_id_and_the_default() {
        let home = tempfile::tempdir().unwrap();
        let mut work = profile("work", home.path(), false);
        work.default = true;
        let config = Config {
            profiles: Some(vec![profile("personal", home.path(), false), work]),
            ..Config::default()
        };
        assert_eq!(Profile::default_of(&config).unwrap().id, "work");
        assert_eq!(
            Profile::resolve(&config, "personal").unwrap().id,
            "personal"
        );
        // A row of the implicit profile isn't moved into a configured one.
        assert!(Profile::resolve(&config, "default").is_err());
        let none = Config {
            profiles: Some(Vec::new()),
            ..Config::default()
        };
        assert!(Profile::default_of(&none).is_err());
    }

    #[test]
    fn a_configured_profile_s_files_are_in_its_own_dirs() {
        let home = tempfile::tempdir().unwrap();
        let mut work = profile("work", home.path(), false);
        work.env
            .insert("PI_CODING_AGENT_SESSION_DIR".into(), "/work/pi".into());
        let p = Profile::configured(work.clone());
        let env = p.harness_env();
        let dir = |p: &Path| p.to_string_lossy().into_owned();
        assert_eq!(env["CLAUDE_CONFIG_DIR"], dir(&work.claude_dir));
        assert_eq!(env["PI_CODING_AGENT_DIR"], dir(&work.pi_dir));
        assert_eq!(env["CODEX_HOME"], dir(&work.codex_dir));
        assert_eq!(env["PI_CODING_AGENT_SESSION_DIR"], "/work/pi");
        assert_eq!(p.claude_dir(), work.claude_dir);
        assert_eq!(crate::slash::disk::pi_agent_dir(&env), work.pi_dir);
        assert_eq!(crate::slash::disk::codex_home(&env), work.codex_dir);
    }

    #[test]
    fn a_session_s_files_are_found_in_its_profile_only() {
        let home = tempfile::tempdir().unwrap();
        let work = Profile::configured(profile("work", home.path(), true));
        let personal = Profile::configured(profile("personal", home.path(), true));
        const ID: &str = "019a0000-0000-7000-8000-000000000001";
        let (w, p) = (work.harness_env(), personal.harness_env());
        let pi = crate::slash::disk::pi_agent_dir(&w).join("sessions/--w--");
        std::fs::create_dir_all(&pi).unwrap();
        std::fs::write(pi.join(format!("2026-12-08T00-00-00_{ID}.jsonl")), "").unwrap();
        let codex = crate::slash::disk::codex_home(&w).join("sessions/2026/12/08");
        std::fs::create_dir_all(&codex).unwrap();
        std::fs::write(
            codex.join(format!("rollout-2026-12-08T00-00-00-{ID}.jsonl")),
            "",
        )
        .unwrap();
        assert!(crate::harness::pi::session_file(&w, ID).is_some());
        assert!(crate::harness::pi::session_file(&p, ID).is_none());
        assert!(crate::harness::codex::rollout(&w, ID).is_some());
        assert!(crate::harness::codex::rollout(&p, ID).is_none());
    }

    #[test]
    fn a_missing_dir_or_agy_off_makes_a_harness_unavailable() {
        let home = tempfile::tempdir().unwrap();
        let mut p = profile("work", home.path(), true);
        p.agy = false;
        std::fs::remove_dir(&p.pi_dir).unwrap();
        let pi_dir = p.pi_dir.clone();
        let p = Profile::configured(p);
        assert_eq!(p.unavailable(Harness::Claude), None);
        assert_eq!(p.unavailable(Harness::Codex), None);
        let pi = p.unavailable(Harness::Pi).unwrap();
        assert!(pi.contains(".pi-work/agent doesn't exist"), "{pi}");
        assert!(p.unavailable(Harness::Agy).unwrap().contains("agy is off"));
        assert!(!pi_dir.exists());
        for harness in Harness::ALL {
            assert_eq!(Profile::implicit().unavailable(harness), None);
        }
    }
}
