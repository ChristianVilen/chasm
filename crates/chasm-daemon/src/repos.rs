//! The repositories the app offers to open ([`FetchReq::Repos`]): the
//! registered projects whose root is still there, folder projects among
//! them, the git repositories directly under the roots, and Home, each
//! with the latest harness session found in it, and the profile it is in.
//! A folder project's latest session is one in its folder, not under it.
//!
//! The roots are each profile's `roots` and the config file's
//! `project_roots`; with neither, there are none. Directories named
//! `*__worktrees`, where a repository's worktrees go by default, aren't
//! repositories of their own: a session in one counts for the repository
//! it is named after.
//!
//! While nothing but Home is listed, the listing suggests what the user
//! may mean: the repositories the harnesses' history ran sessions in, and
//! directories holding repositories, as roots to add.
//!
//! [`FetchReq::Repos`]: chasm_protocol::FetchReq::Repos

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chasm_config::Config;

use chasm_core::channel::ChannelPaths;
use chasm_history::index::{INDEX_FILE, Searcher};
use chasm_model::Harness;
use chasm_protocol::{
    FetchBody, FetchError, ProjectId, ProjectKind, Repo, RepoRoot, RepoUse, RootPreview,
    RootStatus, SuggestedRoot, Suggestions,
};
use rusqlite::{Connection, OpenFlags};

/// The suffix of the directory a repository's worktrees go in by
/// default, beside the repository.
const WORKTREES_SUFFIX: &str = "__worktrees";

/// A directory whose repositories are listed and new projects are made in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Root {
    pub path: PathBuf,
    /// The profile a project made in it is in, if its roots decide one.
    pub profile: Option<String>,
    /// The profile whose `roots` name it; `None` for a project root.
    pub of_profile: Option<String>,
}

/// The roots: each profile's, then the project roots no profile has,
/// each with the profile a project made in it is in, if its roots decide
/// one.
pub(crate) fn roots(config: &Config) -> Vec<Root> {
    let profiles = config.profiles.as_deref().unwrap_or_default();
    let candidates = (profiles.iter())
        .flat_map(|p| {
            p.roots.iter().map(|r| Root {
                path: r.clone(),
                profile: Some(p.id.clone()),
                of_profile: Some(p.id.clone()),
            })
        })
        .chain(config.project_roots.iter().flatten().map(|root| {
            let canonical = crate::profile::canonical(root);
            let profile = crate::profile::by_roots(profiles, &canonical)
                .flatten()
                .map(str::to_owned);
            Root {
                path: root.clone(),
                profile,
                of_profile: None,
            }
        }));
    let mut out: Vec<Root> = Vec::new();
    let mut seen = Vec::new();
    for root in candidates {
        let canonical = crate::profile::canonical(&root.path);
        if !seen.contains(&canonical) {
            seen.push(canonical);
            out.push(root);
        }
    }
    out
}

/// The git repositories directly inside `root`, by name, or what kept it
/// from being read.
pub(crate) fn scan_one(root: &Path) -> Result<Vec<PathBuf>, RootStatus> {
    let entries = std::fs::read_dir(root).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => RootStatus::Missing {},
        _ => RootStatus::Unreadable {
            message: e.to_string(),
        },
    })?;
    let mut repos: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned());
            name.is_some_and(|n| !n.starts_with('.') && !n.ends_with(WORKTREES_SUFFIX))
                && p.is_dir()
                && p.join(".git").exists()
        })
        .collect();
    repos.sort();
    Ok(repos)
}

/// The git repositories directly under each root, with the root, in the
/// roots' order then by name, and what scanning each found.
pub(crate) fn scan(roots: &[PathBuf]) -> (Vec<(PathBuf, PathBuf)>, Vec<RootStatus>) {
    let mut out = Vec::new();
    let mut statuses = Vec::new();
    for root in roots {
        match scan_one(root) {
            Ok(repos) => {
                statuses.push(RootStatus::Scanned { count: repos.len() });
                out.extend(repos.into_iter().map(|r| (r, root.clone())));
            }
            Err(status) => statuses.push(status),
        }
    }
    (out, statuses)
}

/// What adding `path` as a project root would list, or why it can't be
/// one.
pub(crate) fn preview(config: &Config, path: &Path) -> RootPreview {
    let canonical = crate::profile::canonical(path);
    if crate::folder::is_home(&canonical) {
        return RootPreview::Home {};
    }
    let already = (roots(config).iter()).any(|r| crate::profile::canonical(&r.path) == canonical);
    if already {
        return RootPreview::Already {};
    }
    if path.exists() && !path.is_dir() {
        return RootPreview::Unreadable {
            message: "it isn't a folder".into(),
        };
    }
    match scan_one(path) {
        Ok(repos) => RootPreview::Found {
            repos: names(&repos),
        },
        Err(RootStatus::Missing {}) => RootPreview::Missing {},
        Err(RootStatus::Unreadable { message }) => RootPreview::Unreadable { message },
        Err(RootStatus::Scanned { .. }) => unreachable!("an error"),
    }
}

fn names(repos: &[PathBuf]) -> Vec<String> {
    (repos.iter())
        .filter_map(|r| r.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .collect()
}

/// The repository of `repos` a session in `cwd` ran in: the deepest one
/// holding it, or whose worktrees directory holds it; a folder project
/// only if `cwd` is its folder. Walks up from `cwd`, so it costs a lookup
/// per level rather than a comparison per repository.
fn owner(repos: &BTreeMap<String, Repo>, cwd: &str) -> Option<String> {
    for (depth, dir) in Path::new(cwd).ancestors().enumerate() {
        let Some(dir) = dir.to_str() else {
            continue;
        };
        if repos
            .get(dir)
            .is_some_and(|r| depth == 0 || r.kind.is_git())
        {
            return Some(dir.to_owned());
        }
        // A repository's worktrees directory is longer than its parent,
        // so the repository it is named after comes before the parent.
        if let Some(repo) = dir.strip_suffix(WORKTREES_SUFFIX)
            && !repo.ends_with('/')
            && repos.get(repo).is_some_and(|r| r.kind.is_git())
        {
            return Some(repo.to_owned());
        }
    }
    None
}

/// A project: its ID, `None` for Home before it is registered, name, root
/// and kind.
type Registered = (Option<ProjectId>, String, String, ProjectKind);

/// Joins the registered projects, those found under the roots and the
/// sessions' directories, with the harness and time of each directory's
/// latest session.
fn join(
    registered: Vec<Registered>,
    found: Vec<(PathBuf, PathBuf)>,
    sessions: Vec<(String, Harness, i64)>,
) -> Vec<Repo> {
    let mut repos: BTreeMap<String, Repo> = BTreeMap::new();
    for (id, name, root, kind) in registered {
        if !Path::new(&root).is_dir() {
            continue;
        }
        repos.insert(
            root.clone(),
            Repo {
                path: root,
                name,
                kind,
                project: id,
                root: None,
                last: None,
                profile: None,
            },
        );
    }
    for (path, root) in found {
        // As git reports registered roots: symlinks resolved.
        let path = chasm_core::os::canonicalize(&path).unwrap_or(path);
        let key = path.to_string_lossy().into_owned();
        let repo = repos.entry(key.clone()).or_insert_with(|| Repo {
            name: path
                .file_name()
                .map_or_else(|| key.clone(), |n| n.to_string_lossy().into_owned()),
            path: key,
            kind: ProjectKind::Git,
            project: None,
            root: None,
            last: None,
            profile: None,
        });
        repo.root = Some(root.to_string_lossy().into_owned());
    }
    for (cwd, harness, at_ms) in sessions {
        let Some(path) = owner(&repos, &cwd) else {
            continue;
        };
        let repo = repos.get_mut(&path).expect("listed");
        if repo.last.as_ref().is_none_or(|l| l.at_ms < at_ms) {
            repo.last = Some(RepoUse { harness, at_ms });
        }
    }
    repos.into_values().collect()
}

fn open(paths: &ChannelPaths) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let db = Connection::open_with_flags(paths.data_dir.join(crate::db::DB_FILE), flags)?;
    db.busy_timeout(Duration::from_secs(1))?;
    Ok(db)
}

/// The registered projects, and of each profile's Home, `home`: the
/// active profile's, or else an unregistered one that opening registers.
fn registered(
    db: &Connection,
    home: Option<&Path>,
    active: &str,
) -> rusqlite::Result<Vec<Registered>> {
    let mut stmt = db.prepare(
        "SELECT project_id, COALESCE(renamed, name), root, kind FROM projects WHERE kind <> 'home' \
         UNION ALL SELECT project_id, name, root, kind FROM projects \
         WHERE kind = 'home' AND profile_id = ?1",
    )?;
    let rows = stmt.query_map([active], |r| {
        let kind = crate::folder::kind_of(&r.get::<_, String>(3)?);
        Ok((Some(ProjectId(r.get(0)?)), r.get(1)?, r.get(2)?, kind))
    })?;
    let mut registered: Vec<Registered> = rows.collect::<rusqlite::Result<_>>()?;
    if let Some(home) = home
        && !registered.iter().any(|r| r.3 == ProjectKind::Home)
    {
        let root = home.to_string_lossy().into_owned();
        registered.push((None, "Home".into(), root, ProjectKind::Home));
    }
    Ok(registered)
}

/// Answers [`FetchReq::Repos`](chasm_protocol::FetchReq::Repos). The
/// history is optional: without its index, no repository has a latest
/// session, and nothing is suggested from it.
pub(crate) fn list(paths: &ChannelPaths, config: &Config) -> Result<FetchBody, FetchError> {
    let db = open(paths).map_err(|e| FetchError::Internal {
        message: format!("cannot list projects: {e}"),
    })?;
    let active = crate::profile::active(&db, config).map_err(|e| FetchError::Internal {
        message: format!("cannot read the active profile: {e}"),
    })?;
    let home = crate::folder::home();
    let registered =
        registered(&db, home.as_deref(), &active).map_err(|e| FetchError::Internal {
            message: format!("cannot list projects: {e}"),
        })?;
    let roots = roots(config);
    let paths_of: Vec<PathBuf> = roots.iter().map(|r| r.path.clone()).collect();
    let (found, statuses) = scan(&paths_of);
    let sessions = Searcher::open(&paths.data_dir.join(INDEX_FILE))
        .and_then(|s| s.latest_by_cwd())
        .unwrap_or_else(|e| {
            eprintln!("chasmd: cannot read the history for repositories: {e}");
            Vec::new()
        });
    let mut repos = join(registered, found, sessions.clone());
    place(&db, config, &mut repos);
    // What the profile shown lists, besides Home, which every one does.
    let here = |r: &Repo| r.profile.as_deref().is_none_or(|p| p == active);
    let only_home = !(repos.iter()).any(|r| r.kind != ProjectKind::Home && here(r));
    let suggestions = match only_home {
        true => {
            let mut suggestions = suggest(&repos, &paths_of, sessions, home.as_deref());
            place(&db, config, &mut suggestions.repos);
            suggestions.repos.retain(here);
            suggestions.repos.truncate(SUGGESTED_REPOS);
            suggestions
        }
        false => Suggestions::default(),
    };
    let roots = (roots.into_iter().zip(statuses))
        .map(|(root, status)| RepoRoot {
            path: root.path.to_string_lossy().into_owned(),
            profile: root.profile,
            of_profile: root.of_profile,
            status,
        })
        .collect();
    Ok(FetchBody::Repos {
        repos,
        roots,
        suggestions,
    })
}

/// How many repositories from the history are suggested.
const SUGGESTED_REPOS: usize = 3;
/// How many roots are suggested.
const SUGGESTED_ROOTS: usize = 2;
/// How many repositories from the history are looked at to suggest the
/// directories holding them.
const HISTORY_REPOS: usize = 50;
/// Where people keep repositories, under the home directory, suggested as
/// roots when they hold some.
const COMMON_ROOTS: &[&str] = &[
    "code", "src", "projects", "Projects", "dev", "work", "repos",
];
/// Directories under the home directory that are never scanned unasked:
/// macOS asks the user before a program reads them.
const PRIVATE: &[&str] = &["Desktop", "Documents", "Downloads"];

/// What to suggest while nothing but Home is listed: the repositories the
/// history's sessions ran in, outside `listed` and every root, the most
/// recent first; and, with no roots, the directories holding at least two
/// of them, then the common ones, holding any.
fn suggest(
    listed: &[Repo],
    roots: &[PathBuf],
    mut sessions: Vec<(String, Harness, i64)>,
    home: Option<&Path>,
) -> Suggestions {
    sessions.sort_by_key(|(_, _, at)| std::cmp::Reverse(*at));
    let roots: Vec<PathBuf> = roots.iter().map(|r| crate::profile::canonical(r)).collect();
    let private = |dir: &Path| {
        home.is_some_and(|h| dir == h || PRIVATE.iter().any(|p| dir.starts_with(h.join(p))))
    };
    let mut repos: Vec<Repo> = Vec::new();
    for (cwd, harness, at_ms) in sessions {
        if repos.len() == HISTORY_REPOS {
            break;
        }
        let cwd = Path::new(&cwd);
        if private(cwd) || !cwd.is_dir() {
            continue;
        }
        let Some(path) = main_worktree(cwd) else {
            continue;
        };
        let key = path.to_string_lossy().into_owned();
        let taken = repos.iter().any(|r| r.path == key)
            || listed.iter().any(|r| r.path == key)
            || path.parent().is_some_and(|p| roots.iter().any(|r| r == p));
        if taken || private(&path) {
            continue;
        }
        repos.push(Repo {
            name: path
                .file_name()
                .map_or_else(|| key.clone(), |n| n.to_string_lossy().into_owned()),
            path: key,
            kind: ProjectKind::Git,
            project: None,
            root: None,
            last: Some(RepoUse { harness, at_ms }),
            profile: None,
        });
    }
    let mut suggested_roots: Vec<SuggestedRoot> = Vec::new();
    if roots.is_empty() {
        let mut parents: Vec<PathBuf> = Vec::new();
        for repo in &repos {
            let Some(parent) = Path::new(&repo.path).parent() else {
                continue;
            };
            let holding = (repos.iter())
                .filter(|r| Path::new(&r.path).parent() == Some(parent))
                .count();
            if holding >= 2 && !parents.iter().any(|p| p == parent) {
                parents.push(parent.to_owned());
            }
        }
        let common = home
            .into_iter()
            .flat_map(|h| COMMON_ROOTS.iter().map(move |c| h.join(c)));
        for dir in parents.into_iter().chain(common) {
            if suggested_roots.len() == SUGGESTED_ROOTS {
                break;
            }
            let dir = crate::profile::canonical(&dir);
            let key = dir.to_string_lossy().into_owned();
            if private(&dir) || suggested_roots.iter().any(|r| r.path == key) {
                continue;
            }
            let Ok(found) = scan_one(&dir) else {
                continue;
            };
            if !found.is_empty() {
                suggested_roots.push(SuggestedRoot {
                    path: key,
                    repos: names(&found),
                });
            }
        }
    }
    Suggestions {
        repos,
        roots: suggested_roots,
    }
}

/// The main worktree of the git repository holding `dir`, not the home
/// directory's.
fn main_worktree(dir: &Path) -> Option<PathBuf> {
    let common = crate::profile::common_git_dir(dir)?;
    match common.file_name()? == ".git" {
        true => common.parent().map(Path::to_owned),
        false => None,
    }
}

/// Notes the profile of each of `repos`, as a session started there
/// would run in, with profiles configured.
fn place(db: &Connection, config: &Config, repos: &mut [Repo]) {
    if config.profiles.is_none() {
        return;
    }
    for repo in repos {
        // Home is each profile's: listed in every one, never another's.
        if repo.kind == ProjectKind::Home {
            continue;
        }
        let spot = crate::profile::Spot::of(Path::new(&repo.path));
        repo.profile = crate::profile::place(db, config, &spot).ok().map(|p| p.id);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn repo(dir: &Path) {
        fs::create_dir_all(dir.join(".git")).unwrap();
    }

    #[test]
    fn scans_one_level_skipping_worktrees_and_plain_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let code = tmp.path().join("code");
        repo(&code.join("beta"));
        repo(&code.join("alpha"));
        // A repository's worktrees beside it.
        repo(&code.join("alpha__worktrees/feat"));
        fs::create_dir_all(code.join("alpha__worktrees/.git")).unwrap();
        // Not a repository, and one nested too deep.
        repo(&code.join("notes/deeper"));
        repo(&code.join(".hidden"));
        // A worktree's `.git` is a file.
        fs::create_dir_all(code.join("linked")).unwrap();
        fs::write(code.join("linked/.git"), "gitdir: /elsewhere").unwrap();
        let other = tmp.path().join("src");
        repo(&other.join("gamma"));
        let missing = tmp.path().join("missing");
        let (found, statuses) = scan(&[code.clone(), missing, other.clone()]);
        assert_eq!(
            statuses,
            [
                RootStatus::Scanned { count: 3 },
                RootStatus::Missing {},
                RootStatus::Scanned { count: 1 },
            ]
        );
        let names: Vec<_> = found
            .iter()
            .map(|(p, r)| (p.strip_prefix(tmp.path()).unwrap().to_owned(), r.clone()))
            .collect();
        assert_eq!(
            names,
            [
                (PathBuf::from("code/alpha"), code.clone()),
                (PathBuf::from("code/beta"), code.clone()),
                (PathBuf::from("code/linked"), code),
                (PathBuf::from("src/gamma"), other),
            ]
        );
    }

    fn id(id: &str) -> Option<ProjectId> {
        Some(ProjectId(id.into()))
    }

    #[test]
    fn a_folder_project_s_latest_session_is_one_in_its_own_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let home = chasm_core::os::canonicalize(tmp.path()).unwrap();
        fs::create_dir_all(home.join("Downloads")).unwrap();
        let s = |p: &Path| p.to_string_lossy().into_owned();
        let registered = vec![(id("h"), "Home".into(), s(&home), ProjectKind::Home)];
        let sessions = vec![
            (s(&home.join("Downloads")), Harness::Codex, 30),
            (s(&home), Harness::Claude, 20),
        ];
        let repos = join(registered, Vec::new(), sessions);
        assert_eq!(repos.len(), 1);
        assert_eq!(repos[0].kind, ProjectKind::Home);
        let last = repos[0].last.as_ref().map(|l| (l.harness, l.at_ms));
        assert_eq!(last, Some((Harness::Claude, 20)));
    }

    #[test]
    fn joins_projects_repositories_and_their_latest_sessions() {
        let tmp = tempfile::tempdir().unwrap();
        let root = chasm_core::os::canonicalize(tmp.path()).unwrap();
        let code = root.join("code");
        for name in ["chasm", "aven", "checkle"] {
            repo(&code.join(name));
        }
        let s = |p: &Path| p.to_string_lossy().into_owned();
        let registered = vec![
            (
                id("p1"),
                "chasm".into(),
                s(&code.join("chasm")),
                ProjectKind::Git,
            ),
            // Its root is gone: not offered.
            (
                id("p2"),
                "old".into(),
                s(&root.join("old")),
                ProjectKind::Git,
            ),
            // Registered outside the roots.
            (id("p3"), "far".into(), s(&root), ProjectKind::Git),
        ];
        let (found, _) = scan(std::slice::from_ref(&code));
        let sessions = vec![
            (s(&code.join("chasm/crates")), Harness::Claude, 10),
            (s(&code.join("chasm__worktrees/feat")), Harness::Codex, 30),
            (s(&code.join("chasm")), Harness::Claude, 20),
            (s(&code.join("aven")), Harness::Claude, 5),
            // A sibling sharing a prefix isn't in aven.
            (s(&code.join("avenue")), Harness::Claude, 50),
            (s(&root.join("elsewhere")), Harness::Claude, 99),
        ];
        let repos = join(registered, found, sessions);
        let short: Vec<_> = repos
            .iter()
            .map(|r| {
                (
                    r.name.as_str(),
                    r.project.as_ref().map(|p| p.0.as_str()),
                    r.root.is_some(),
                    r.last.as_ref().map(|l| (l.harness, l.at_ms)),
                )
            })
            .collect();
        assert_eq!(
            short,
            [
                // The registered root holds every session outside the
                // repositories in it.
                ("far", Some("p3"), false, Some((Harness::Claude, 99))),
                ("aven", None, true, Some((Harness::Claude, 5))),
                ("chasm", Some("p1"), true, Some((Harness::Codex, 30))),
                ("checkle", None, true, None),
            ]
        );
    }

    #[test]
    fn each_repository_is_in_the_profile_its_sessions_would_run_in() {
        let tmp = tempfile::tempdir().unwrap();
        let base = chasm_core::os::canonicalize(tmp.path()).unwrap();
        for dir in ["code/app", "work/acme/api", "elsewhere/tool"] {
            repo(&base.join(dir));
        }
        let yaml = format!(
            "profiles:\n  personal:\n    roots: [{0}]\n    default: true\n  work:\n    roots: [{1}]\n",
            base.join("code").display(),
            base.join("work").display()
        );
        let config = chasm_config::parse(&yaml, "stable", &base).config.unwrap();
        let db = crate::db::open(&base.join(crate::db::DB_FILE)).unwrap();
        let mut repos: Vec<Repo> = ["code/app", "work/acme/api", "elsewhere/tool"]
            .iter()
            .map(|dir| Repo {
                path: base.join(dir).to_string_lossy().into_owned(),
                name: (*dir).into(),
                kind: ProjectKind::Git,
                project: None,
                root: None,
                last: None,
                profile: None,
            })
            .collect();
        place(&db, &config, &mut repos);
        let profiles: Vec<_> = repos.iter().map(|r| r.profile.as_deref()).collect();
        // Outside every root, it's for the user to choose.
        assert_eq!(profiles, [Some("personal"), Some("work"), None]);

        place(&db, &Config::default(), &mut repos[2..]);
        assert_eq!(repos[2].profile, None);
    }
}
