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

use chasm_config::Config;
use chasm_model::Harness;
use rusqlite::{Connection, OptionalExtension, params};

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
    pub fn configured(profile: chasm_config::Profile) -> Self {
        #[cfg(windows)]
        let profile = {
            let mut profile = profile;
            profile.env = profile
                .env
                .into_iter()
                .filter_map(|(key, value)| {
                    let key = key.to_ascii_uppercase();
                    if key.starts_with("CHASM_")
                        || matches!(
                            key.as_str(),
                            Harness::CLAUDE_CONFIG_ENV
                                | Harness::PI_CONFIG_ENV
                                | Harness::CODEX_CONFIG_ENV
                        )
                    {
                        return None;
                    }
                    Some((key, value))
                })
                .collect();
            profile
        };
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
                .cloned()
                .map(Self::configured)
                .ok_or_else(|| format!("profile {id:?} isn't in config.yaml's profiles")),
        }
    }

    /// The default profile of `config`.
    pub fn default_of(config: &Config) -> Result<Self, String> {
        match &config.profiles {
            None => Ok(Self::implicit()),
            Some(profiles) => chasm_config::default_profile(profiles)
                .cloned()
                .map(Self::configured)
                .ok_or_else(|| {
                    "no profile in config.yaml can be used; `chasm config check` says why"
                        .to_owned()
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
        // Claude keys its keychain login by the path in CLAUDE_CONFIG_DIR,
        // so for its default directory the variable stays unset and the
        // login a terminal `claude` uses applies.
        let home = p
            .env
            .get("HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from));
        if !is_default_claude_dir(&p.claude_dir, home.as_deref()) {
            dir(Harness::CLAUDE_CONFIG_ENV, &p.claude_dir);
        }
        dir(Harness::PI_CONFIG_ENV, &p.pi_dir);
        dir(Harness::CODEX_CONFIG_ENV, &p.codex_dir);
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

    /// Why this profile can't start `harness`: Codex or agy turned off, or the
    /// directory it would run the harness with missing, which chasm never
    /// creates so that a typo doesn't look like a lost login. The
    /// implicit profile has no such reason.
    pub fn unavailable(&self, harness: Harness) -> Option<String> {
        let p = self.configured.as_ref()?;
        let dir: &PathBuf = match harness {
            Harness::Agy if !p.agy => {
                return Some(format!("agy is off in the {} profile", p.label));
            }
            Harness::OpenCode if !p.opencode => {
                return Some(format!("OpenCode is off in the {} profile", p.label));
            }
            Harness::Agy | Harness::OpenCode => return None,
            Harness::Codex if !p.codex => {
                return Some(format!("Codex is off in the {} profile", p.label));
            }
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
    db: &Connection,
    config: &Config,
    session: &str,
) -> Result<Profile, String> {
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

/// The profile whose files hold `harness`'s own session `native`: the
/// one of the chasm session that ran it, else the one the history index
/// found it in, if still configured; `None` when neither is known.
pub(crate) fn of_native(
    shared: &crate::Shared,
    harness: chasm_model::Harness,
    native: &str,
) -> Result<Option<Profile>, String> {
    match ran_by_chasm(shared, harness, native)? {
        Some(profile) => Ok(Some(profile)),
        None => Ok(indexed(shared, harness, native)),
    }
}

/// The profile the history index found `harness`'s session `native` in.
/// The index is a cache: one unreadable, or naming a profile no longer
/// configured, knows nothing.
fn indexed(shared: &crate::Shared, harness: Harness, native: &str) -> Option<Profile> {
    let path = shared.paths.data_dir.join(chasm_history::index::INDEX_FILE);
    let searcher = chasm_history::index::Searcher::open(&path).ok()?;
    let id = searcher.session(harness, native).ok()??.profile?;
    Profile::resolve(&shared.settings.config(), &id).ok()
}

fn ran_by_chasm(
    shared: &crate::Shared,
    harness: Harness,
    native: &str,
) -> Result<Option<Profile>, String> {
    let session: Option<String> = shared
        .db()
        .query_row(
            "SELECT p.session_id FROM provider_sessions p \
             JOIN sessions s ON s.session_id = p.session_id \
             WHERE p.provider_session_id = ?1 AND s.harness = ?2",
            params![native, harness.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| format!("cannot read the provider sessions: {e}"))?;
    session.map(|s| of_session_now(shared, &s)).transpose()
}

/// Where the harness of run `run` of `session` keeps its files, as it
/// was started: the harness directory variables of its intent, so a
/// profile edited since doesn't move them. Else, for a run with no
/// intent, the session's profile's ([`Profile::harness_env`]).
pub(crate) fn run_harness_env(
    db: &rusqlite::Connection,
    source: &crate::source::RunSource,
    config: &Config,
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
    Ok(of_session(db, config, session)?.harness_env())
}

/// The profile of project `project`, whose agents, shells, hooks and
/// `gh` runs use its accounts.
pub(crate) fn of_project(
    shared: &crate::Shared,
    project: &chasm_protocol::ProjectId,
) -> Result<Profile, String> {
    let config = shared.settings.config();
    of_project_in(&shared.db(), &config, project)
}

/// [`of_project`], read from `db` in `config`.
pub(crate) fn of_project_in(
    db: &Connection,
    config: &Config,
    project: &chasm_protocol::ProjectId,
) -> Result<Profile, String> {
    let row: Option<(String, Option<String>)> = db
        .query_row(
            "SELECT root, profile_id FROM projects WHERE project_id = ?1",
            [&project.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| format!("cannot read the project's profile: {e}"))?;
    let (root, id) = row.ok_or_else(|| format!("no project {}", project.0))?;
    Ok(project_profile(
        db,
        config,
        &project.0,
        Path::new(&root),
        id,
    )?)
}

/// Why a directory has no profile.
#[derive(Debug)]
pub(crate) enum Unplaced {
    /// No profile's roots decide the directory, outside them, nor was one
    /// chosen for it.
    Choose(PathBuf),
    Failed(String),
}

impl From<String> for Unplaced {
    fn from(reason: String) -> Self {
        Self::Failed(reason)
    }
}

impl From<Unplaced> for String {
    fn from(unplaced: Unplaced) -> Self {
        match unplaced {
            Unplaced::Choose(dir) => ask(&dir),
            Unplaced::Failed(reason) => reason,
        }
    }
}

impl Unplaced {
    /// The rejection of a client's action that would start something in
    /// the directory, as `harness`'s.
    pub(crate) fn rejection(self, harness: chasm_protocol::Harness) -> chasm_protocol::Rejection {
        match self {
            Self::Choose(dir) => chasm_protocol::Rejection::ProfileRequired {
                path: dir.to_string_lossy().into_owned(),
            },
            Self::Failed(reason) => {
                chasm_protocol::Rejection::HarnessUnavailable { harness, reason }
            }
        }
    }
}

/// The profile of the project `project` rooted at `root`, which has
/// profile `id`. One the user is yet to choose a profile for takes the
/// one its root is in now, if any, from then on.
fn project_profile(
    db: &Connection,
    config: &Config,
    project: &str,
    root: &Path,
    id: Option<String>,
) -> Result<Profile, Unplaced> {
    if let Some(id) = id {
        return Ok(Profile::resolve(config, &id)?);
    }
    let Some(profiles) = &config.profiles else {
        return Ok(Profile::implicit());
    };
    let id = placed(db, profiles, root)?.ok_or_else(|| Unplaced::Choose(root.to_owned()))?;
    let profile = Profile::resolve(config, &id)?;
    let set = db
        .execute(
            "UPDATE projects SET profile_id = ?1 WHERE project_id = ?2 AND profile_id IS NULL",
            params![id, project],
        )
        .map_err(|e| format!("cannot record the project's profile: {e}"))?;
    if set == 1 {
        return Ok(profile);
    }
    // Chosen meanwhile, as by `chasm ctl profile place`.
    let id: Option<String> = db
        .query_row(
            "SELECT profile_id FROM projects WHERE project_id = ?1",
            [project],
            |r| r.get(0),
        )
        .map_err(|e| format!("cannot read the project's profile: {e}"))?;
    let id = id.ok_or_else(|| Unplaced::Choose(root.to_owned()))?;
    Ok(Profile::resolve(config, &id)?)
}

/// A directory as placement reads it: canonical, with the common git
/// directory of the repository holding it. Read before the database is
/// locked, as it asks the file system.
pub(crate) struct Spot {
    dir: PathBuf,
    common: Option<PathBuf>,
}

impl Spot {
    pub(crate) fn of(dir: &Path) -> Self {
        let dir = canonical(dir);
        let common = common_git_dir(&dir);
        Self { dir, common }
    }
}

/// The profile a new session or terminal in `dir` starts in ([`place`]).
pub(crate) fn for_new(shared: &crate::Shared, dir: &Path) -> Result<Profile, Unplaced> {
    let config = shared.settings.config();
    if config.profiles.is_none() {
        return Ok(Profile::implicit());
    }
    let spot = Spot::of(dir);
    place(&shared.db(), &config, &spot)
}

/// The profile of `spot`: the active one for the home directory, as each
/// profile has its own Home; its project's, for a directory in a project
/// chasm knows, or a folder project's folder; else, as [`placed`] says,
/// that of where chasm registers the repository holding it, its main
/// checkout, or of the directory itself outside a repository. `Err` says
/// to choose one, as more than one could be meant.
pub(crate) fn place(db: &Connection, config: &Config, spot: &Spot) -> Result<Profile, Unplaced> {
    let Some(profiles) = &config.profiles else {
        return Ok(Profile::implicit());
    };
    if crate::folder::is_home(&spot.dir) {
        let id = active(db, config).map_err(|e| format!("cannot read the active profile: {e}"))?;
        return Ok(Profile::resolve(config, &id)?);
    }
    let folder: Option<(String, Option<String>)> = db
        .query_row(
            "SELECT project_id, profile_id FROM projects WHERE kind = 'folder' AND root = ?1",
            [spot.dir.to_string_lossy()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| format!("cannot read the projects: {e}"))?;
    if let Some((project, id)) = folder {
        return project_profile(db, config, &project, &spot.dir, id);
    }
    if let Some(common) = &spot.common {
        let project: Option<(String, String, Option<String>)> = db
            .query_row(
                "SELECT project_id, root, profile_id FROM projects WHERE common_git_dir = ?1",
                [common.to_string_lossy()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| format!("cannot read the projects: {e}"))?;
        if let Some((project, root, id)) = project {
            return project_profile(db, config, &project, Path::new(&root), id);
        }
    }
    let at = main_checkout(spot.common.as_deref()).unwrap_or(&spot.dir);
    let id = placed(db, profiles, at)?.ok_or_else(|| Unplaced::Choose(at.to_owned()))?;
    Ok(Profile::resolve(config, &id)?)
}

/// The main checkout of the repository whose common git directory is
/// `common`, where chasm registers it: the directory holding it, for one
/// named `.git`.
pub(crate) fn main_checkout(common: Option<&Path>) -> Option<&Path> {
    common
        .filter(|c| c.file_name() == Some(".git".as_ref()))
        .and_then(Path::parent)
}

/// The profile a new project at `root` is registered in, as [`placed`]
/// says; `None` while the user is yet to choose one.
pub(crate) fn seed(
    db: &Connection,
    config: &Config,
    root: &Path,
) -> Result<Option<String>, String> {
    match &config.profiles {
        None => Ok(Some(chasm_config::IMPLICIT_PROFILE.to_owned())),
        Some(profiles) => {
            Ok(placed(db, profiles, root)?.filter(|id| profiles.iter().any(|p| p.id == *id)))
        }
    }
}

/// The profile of `dir`: that whose roots hold it most closely; else, if
/// none does or two do as closely, that the user chose for the closest
/// place holding it ([`chosen`]); else the only one.
pub(crate) fn placed(
    db: &Connection,
    profiles: &[chasm_config::Profile],
    dir: &Path,
) -> Result<Option<String>, String> {
    if let Some(Some(id)) = by_roots(profiles, dir) {
        return Ok(Some(id.to_owned()));
    }
    if let Some((_, id)) = chosen(db, dir)? {
        return Ok(Some(id));
    }
    Ok(match profiles {
        [only] => Some(only.id.clone()),
        _ => None,
    })
}

/// The place the user chose a profile for that holds `dir` most closely,
/// and the profile.
pub(crate) fn chosen(db: &Connection, dir: &Path) -> Result<Option<(PathBuf, String)>, String> {
    for place in dir.ancestors() {
        let id: Option<String> = db
            .query_row(
                "SELECT profile_id FROM place_profiles WHERE path = ?1",
                [place.to_string_lossy()],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| format!("cannot read the places' profiles: {e}"))?;
        if let Some(id) = id {
            return Ok(Some((place.to_owned(), id)));
        }
    }
    Ok(None)
}

/// The profile the app shows: the one stored while config.yaml sets it,
/// else the default profile.
pub(crate) fn active(db: &Connection, config: &Config) -> rusqlite::Result<String> {
    let stored: Option<String> = db
        .query_row(
            "SELECT profile_id FROM active_profile WHERE id = 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = stored
        && crate::ownership::known(config).contains(&id)
    {
        return Ok(id);
    }
    Ok(Profile::default_of(config)
        .map_or_else(|_| chasm_config::IMPLICIT_PROFILE.to_owned(), |p| p.id))
}

/// The profile whose roots hold `dir` most closely, component by
/// component: `Some(None)` when roots of two profiles hold it as closely,
/// `None` when none does.
pub(crate) fn by_roots<'a>(
    profiles: &'a [chasm_config::Profile],
    dir: &Path,
) -> Option<Option<&'a str>> {
    let mut best: Option<(usize, &str, bool)> = None;
    for p in profiles {
        for root in &p.roots {
            best = closer(best, &canonical(root), &p.id, dir);
        }
    }
    best.map(|(_, id, tie)| (!tie).then_some(id))
}

/// [`by_roots`] among `roots`, canonical, each with its profile.
pub(crate) fn closest<'a>(roots: &'a [(PathBuf, String)], dir: &Path) -> Option<Option<&'a str>> {
    let mut best = None;
    for (root, id) in roots {
        best = closer(best, root, id, dir);
    }
    best.map(|(_, id, tie)| (!tie).then_some(id))
}

/// The closest of `best` and `root`, profile `id`'s, to hold `dir`: its
/// depth, profile and whether another profile's root is as close.
fn closer<'a>(
    best: Option<(usize, &'a str, bool)>,
    root: &Path,
    id: &'a str,
    dir: &Path,
) -> Option<(usize, &'a str, bool)> {
    if !dir.starts_with(root) {
        return best;
    }
    let depth = root.components().count();
    match best {
        Some((d, _, _)) if d > depth => best,
        Some((d, best_id, tie)) if d == depth => Some((d, best_id, tie || best_id != id)),
        _ => Some((depth, id, false)),
    }
}

/// Why `dir` has no profile yet: no profile's roots decide it.
pub(crate) fn ask(dir: &Path) -> String {
    format!(
        "{} has no profile; choose one: chasm ctl profile place {} <profile>",
        tilde(dir),
        dir.display()
    )
}

/// `path`, canonical if it can be.
pub(crate) fn canonical(path: &Path) -> PathBuf {
    chasm_core::os::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// The common git directory of the repository holding `dir`, found from
/// its `.git` without running git: that directory, or, for a linked
/// worktree, the one its git directory's `commondir` names. Canonical, as
/// `projects.common_git_dir` is. A repository at the home directory holds
/// nothing, as chasm never takes it for a project.
pub(crate) fn common_git_dir(dir: &Path) -> Option<PathBuf> {
    let home = crate::folder::home();
    for ancestor in dir.ancestors() {
        if home.as_deref() == Some(ancestor) {
            continue;
        }
        let dot_git = ancestor.join(".git");
        let Ok(meta) = std::fs::metadata(&dot_git) else {
            continue;
        };
        if meta.is_dir() {
            return Some(canonical(&dot_git));
        }
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let git_dir = ancestor.join(text.strip_prefix("gitdir:")?.trim());
        let common = match std::fs::read_to_string(git_dir.join("commondir")) {
            Ok(common) => git_dir.join(common.trim()),
            Err(_) => git_dir,
        };
        return Some(canonical(&common));
    }
    None
}

/// Learns the GitHub Enterprise hosts of each profile's `gh` in `config`,
/// which chasmd's own configuration may not know.
pub(crate) fn learn_hosts(hosts: &chasm_catalog::github::Hosts, config: &Config) {
    for p in config.profiles.iter().flatten() {
        let profile = Profile::configured(p.clone());
        if let Some(dir) = profile.gh_dir() {
            hosts.learn_config(&dir);
        }
        if let Some(host) = p.env.get("GH_HOST") {
            hosts.learn(host);
        }
    }
}

/// What says where a harness keeps its files.
const HARNESS_VARS: &[&str] = &[
    "HOME",
    Harness::CLAUDE_CONFIG_ENV,
    Harness::PI_CONFIG_ENV,
    "PI_CODING_AGENT_SESSION_DIR",
    Harness::CODEX_CONFIG_ENV,
];

/// Names, in the environment of every child of a configured profile, the
/// profile, for a shell's rc files to branch on.
pub const PROFILE_ENV: &str = "CHASM_PROFILE";

/// Whether `dir` is Claude's default configuration directory, `~/.claude`
/// under `home`, whatever its trailing slashes or `.` components. Claude
/// keys its keychain credentials by the path in `CLAUDE_CONFIG_DIR`, so
/// the variable must stay unset for this directory to use the login a
/// terminal `claude` has.
pub(crate) fn is_default_claude_dir(dir: &Path, home: Option<&Path>) -> bool {
    let Some(home) = home else { return false };
    let norm = |p: &Path| p.components().collect::<PathBuf>();
    norm(dir) == norm(&Harness::Claude.default_config_dir(home))
}

/// `path` with the home directory written `~`.
pub(crate) fn tilde(path: &Path) -> String {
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
    fn default_claude_dir_leaves_the_variable_unset() {
        let home = tempfile::tempdir().unwrap();
        let mut p = profile("p", home.path(), true);
        p.env.insert(
            "HOME".to_owned(),
            home.path().to_string_lossy().into_owned(),
        );
        p.claude_dir = home.path().join(".claude");
        let overlay = Profile::configured(p.clone()).overlay();
        assert!(!overlay.contains_key("CLAUDE_CONFIG_DIR"));
        assert!(overlay.contains_key("CODEX_HOME"));
        p.claude_dir = home.path().join(".claude/");
        assert!(
            !Profile::configured(p.clone())
                .overlay()
                .contains_key("CLAUDE_CONFIG_DIR")
        );
        p.claude_dir = home.path().join(".claude-work");
        assert_eq!(
            Profile::configured(p).overlay()["CLAUDE_CONFIG_DIR"],
            home.path().join(".claude-work").to_string_lossy()
        );
    }

    #[test]
    fn default_claude_dir_is_normalised() {
        let h = Path::new("/h");
        assert!(is_default_claude_dir(Path::new("/h/.claude"), Some(h)));
        assert!(is_default_claude_dir(Path::new("/h/.claude/"), Some(h)));
        assert!(is_default_claude_dir(
            Path::new("/h/./.claude"),
            Some(Path::new("/h/"))
        ));
        assert!(!is_default_claude_dir(
            Path::new("/h/.claude-work"),
            Some(h)
        ));
        assert!(!is_default_claude_dir(Path::new("/h/.claude"), None));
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
    fn a_missing_dir_or_a_harness_turned_off_makes_it_unavailable() {
        let home = tempfile::tempdir().unwrap();
        let mut off = profile("work", home.path(), true);
        off.codex = false;
        let off = Profile::configured(off);
        assert!(
            off.unavailable(Harness::Codex)
                .unwrap()
                .contains("Codex is off")
        );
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

#[cfg(test)]
mod placement_tests {
    use super::tests::profile;
    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let status = chasm_core::spawn::status(
            std::process::Command::new("git")
                .current_dir(dir)
                .args(args),
        )
        .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    /// A repository at `root` with one commit.
    fn repo(root: &Path) {
        std::fs::create_dir_all(root).unwrap();
        git(root, &["init", "-q", "-b", "main"]);
        git(
            root,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "x",
            ],
        );
    }

    struct Fx {
        _tmp: tempfile::TempDir,
        base: PathBuf,
        db: Connection,
        config: Config,
    }

    /// Profiles `work`, its root `base/work`, and `personal`, its roots
    /// `base/code` and `base/code/clients/acme/personal`; and `acme`, its
    /// root `base/code/clients/acme`.
    fn fx() -> Fx {
        let tmp = tempfile::tempdir().unwrap();
        let base = chasm_core::os::canonicalize(tmp.path()).unwrap();
        let mut work = profile("work", &base, false);
        work.roots = vec![base.join("work")];
        let mut personal = profile("personal", &base, false);
        personal.roots = vec![base.join("code"), base.join("code/clients/acme/personal")];
        let mut acme = profile("acme", &base, false);
        acme.roots = vec![base.join("code/clients/acme")];
        let db = crate::db::open(&base.join("chasm.sqlite")).unwrap();
        Fx {
            _tmp: tmp,
            base,
            db,
            config: Config {
                profiles: Some(vec![work, personal, acme]),
                ..Config::default()
            },
        }
    }

    fn placed_id(fx: &Fx, dir: &Path) -> Result<String, String> {
        place(&fx.db, &fx.config, &Spot::of(dir))
            .map(|p| p.id)
            .map_err(String::from)
    }

    fn register(fx: &Fx, root: &Path) -> String {
        let id = format!("p-{}", root.file_name().unwrap().to_string_lossy());
        let seeded = seed(&fx.db, &fx.config, root).unwrap();
        fx.db
            .execute(
                "INSERT INTO projects (project_id, common_git_dir, root, name, created_at, \
                 profile_id) VALUES (?1, ?2, ?3, 'x', 0, ?4)",
                params![
                    id,
                    canonical(&root.join(".git")).to_string_lossy(),
                    root.to_string_lossy(),
                    seeded
                ],
            )
            .unwrap();
        id
    }

    #[test]
    fn the_closest_root_wins_by_whole_components() {
        let fx = fx();
        let profiles = fx.config.profiles.as_deref().unwrap();
        let b = &fx.base;
        assert_eq!(by_roots(profiles, &b.join("work/x")), Some(Some("work")));
        assert_eq!(
            by_roots(profiles, &b.join("code/x")),
            Some(Some("personal"))
        );
        // Nested roots: the deeper one, then deeper again.
        assert_eq!(
            by_roots(profiles, &b.join("code/clients/acme/x")),
            Some(Some("acme"))
        );
        assert_eq!(
            by_roots(profiles, &b.join("code/clients/acme/personal/x")),
            Some(Some("personal"))
        );
        // A sibling sharing a root's name as a prefix isn't in it.
        assert_eq!(by_roots(profiles, &b.join("workshop/x")), None);
        assert_eq!(
            by_roots(profiles, &b.join("code/clients/acme-other")),
            Some(Some("personal"))
        );
    }

    #[test]
    fn two_profiles_with_the_same_root_leave_the_choice_to_the_user() {
        let mut fx = fx();
        let shared = fx.base.join("shared");
        for p in fx.config.profiles.as_mut().unwrap().iter_mut().take(2) {
            p.roots.push(shared.clone());
        }
        let profiles = fx.config.profiles.as_deref().unwrap();
        assert_eq!(by_roots(profiles, &shared.join("x")), Some(None));
        std::fs::create_dir_all(shared.join("x")).unwrap();
        let asked = placed_id(&fx, &shared.join("x")).unwrap_err();
        assert!(asked.contains("chasm ctl profile place"), "{asked}");
        fx.db
            .execute(
                "INSERT INTO place_profiles VALUES (?1, 'personal', 0)",
                [shared.to_string_lossy()],
            )
            .unwrap();
        assert_eq!(placed_id(&fx, &shared.join("x")).unwrap(), "personal");
    }

    #[test]
    fn a_place_outside_the_roots_takes_the_profile_chosen_for_it_or_the_only_one() {
        let mut fx = fx();
        let scratch = fx.base.join("scratch/deep");
        std::fs::create_dir_all(&scratch).unwrap();
        assert!(placed_id(&fx, &scratch).is_err());
        fx.db
            .execute(
                "INSERT INTO place_profiles VALUES (?1, 'work', 0)",
                [fx.base.join("scratch").to_string_lossy()],
            )
            .unwrap();
        assert_eq!(placed_id(&fx, &scratch).unwrap(), "work");
        // With a single profile there's nothing to choose.
        fx.config.profiles.as_mut().unwrap().truncate(1);
        fx.db.execute("DELETE FROM place_profiles", []).unwrap();
        assert_eq!(placed_id(&fx, &scratch).unwrap(), "work");
        // Without profiles, every place is the implicit profile's.
        fx.config.profiles = None;
        assert_eq!(placed_id(&fx, &scratch).unwrap(), "default");
    }

    #[test]
    fn a_project_s_worktrees_follow_it_wherever_they_are() {
        let fx = fx();
        let root = fx.base.join("work/app");
        repo(&root);
        let elsewhere = fx.base.join("code/app-wt");
        git(
            &root,
            &["worktree", "add", "-q", "-b", "wt", "../../code/app-wt"],
        );
        // Before chasm knows the repository, a linked worktree is placed
        // where its main checkout is.
        assert_eq!(placed_id(&fx, &elsewhere).unwrap(), "work");
        let project = register(&fx, &root);
        assert_eq!(
            of_project_in(
                &fx.db,
                &fx.config,
                &chasm_protocol::ProjectId(project.clone())
            )
            .unwrap()
            .id,
            "work"
        );
        // A moved project takes its worktrees along, wherever they are.
        fx.db
            .execute(
                "UPDATE projects SET profile_id = 'acme' WHERE project_id = ?1",
                [&project],
            )
            .unwrap();
        assert_eq!(placed_id(&fx, &elsewhere).unwrap(), "acme");
        assert_eq!(placed_id(&fx, &root.join("src")).unwrap(), "acme");
    }

    #[test]
    fn a_project_outside_the_roots_waits_for_a_choice_until_a_root_holds_it() {
        let mut fx = fx();
        let root = fx.base.join("elsewhere/tool");
        repo(&root);
        let project = chasm_protocol::ProjectId(register(&fx, &root));
        let asked = of_project_in(&fx.db, &fx.config, &project).unwrap_err();
        assert!(asked.contains("chasm ctl profile place"), "{asked}");
        assert!(placed_id(&fx, &root).is_err());
        // Once a root holds it, the project is that profile's for good.
        fx.config.profiles.as_mut().unwrap()[0]
            .roots
            .push(fx.base.join("elsewhere"));
        assert_eq!(
            of_project_in(&fx.db, &fx.config, &project).unwrap().id,
            "work"
        );
        fx.config.profiles.as_mut().unwrap()[0].roots.pop();
        assert_eq!(
            of_project_in(&fx.db, &fx.config, &project).unwrap().id,
            "work"
        );
    }

    #[test]
    fn rows_of_a_profile_the_config_lacks_are_counted() {
        let fx = fx();
        for (id, profile) in [("a", "work"), ("b", "gone"), ("c", "default")] {
            fx.db
                .execute(
                    "INSERT INTO projects (project_id, common_git_dir, root, name, created_at, \
                     profile_id) VALUES (?1, ?1, ?1, 'x', 0, ?2)",
                    [id, profile],
                )
                .unwrap();
        }
        fx.db
            .execute("INSERT INTO place_profiles VALUES ('/p', 'gone', 0)", [])
            .unwrap();
        let unknown = crate::ownership::unknown(&fx.db, &fx.config).unwrap();
        assert_eq!(
            (unknown.projects, unknown.places, unknown.sessions),
            (2, 1, 0)
        );
        assert_eq!(unknown.ids, ["default", "gone"]);
        let implicit = crate::ownership::unknown(&fx.db, &Config::default()).unwrap();
        assert_eq!((implicit.projects, implicit.places), (2, 1));
    }
}
