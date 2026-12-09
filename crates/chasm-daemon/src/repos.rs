//! The repositories the app offers to open ([`FetchReq::Repos`]): the
//! registered projects whose root is still there, folder projects among
//! them, the git repositories directly under the project roots, and Home,
//! each with the latest harness session found in it, and the profile it
//! is in. A folder project's latest session is one in its folder, not
//! under it.
//!
//! The roots are the config file's `project_roots`, else `~/code`.
//! Directories named `*__worktrees`, where a repository's worktrees go by
//! default, aren't repositories of their own: a session in one counts
//! for the repository it is named after.
//!
//! [`FetchReq::Repos`]: chasm_protocol::FetchReq::Repos

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chasm_config::Config;

use chasm_core::channel::ChannelPaths;
use chasm_history::index::{INDEX_FILE, Searcher};
use chasm_model::Harness;
use chasm_protocol::{FetchBody, FetchError, ProjectId, ProjectKind, Repo, RepoRoot, RepoUse};
use rusqlite::{Connection, OpenFlags};

/// The suffix of the directory a repository's worktrees go in by
/// default, beside the repository.
const WORKTREES_SUFFIX: &str = "__worktrees";

/// The directories whose repositories are offered: `configured`, the
/// config's `project_roots`, else `~/code`.
pub(crate) fn roots(configured: Option<&[PathBuf]>) -> Vec<PathBuf> {
    match configured {
        Some(roots) => roots.to_vec(),
        None => chasm_history::home()
            .map(|h| h.join("code"))
            .into_iter()
            .collect(),
    }
}

/// Where a new project can be made by its name: each profile's roots,
/// then the project roots no profile has, each with the profile a project
/// made in it is in, if its roots decide one. With profiles configured,
/// only the project roots configured as such count, not the default.
pub(crate) fn create_roots(config: &Config) -> Vec<(PathBuf, Option<String>)> {
    let profiles = config.profiles.as_deref().unwrap_or_default();
    let project_roots = match &config.profiles {
        Some(_) => config.project_roots.clone().unwrap_or_default(),
        None => roots(config.project_roots.as_deref()),
    };
    let candidates = (profiles.iter())
        .flat_map(|p| p.roots.iter().map(|r| (r.clone(), Some(p.id.clone()))))
        .chain(project_roots.into_iter().map(|root| {
            let canonical = crate::profile::canonical(&root);
            let profile = crate::profile::by_roots(profiles, &canonical)
                .flatten()
                .map(str::to_owned);
            (root, profile)
        }));
    let mut out: Vec<(PathBuf, Option<String>)> = Vec::new();
    let mut seen = Vec::new();
    for (root, profile) in candidates {
        let canonical = crate::profile::canonical(&root);
        if !seen.contains(&canonical) {
            seen.push(canonical);
            out.push((root, profile));
        }
    }
    out
}

/// The git repositories directly under each root, with the root, in the
/// roots' order then by name. A missing root has none.
pub(crate) fn scan(roots: &[PathBuf]) -> Vec<(PathBuf, PathBuf)> {
    let mut out = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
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
        out.extend(repos.into_iter().map(|r| (r, root.clone())));
    }
    out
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
        let path = std::fs::canonicalize(&path).unwrap_or(path);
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
        "SELECT project_id, name, root, kind FROM projects WHERE kind <> 'home' \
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
/// session.
pub(crate) fn list(
    paths: &ChannelPaths,
    roots: &[PathBuf],
    config: &Config,
) -> Result<FetchBody, FetchError> {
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
    let found = scan(roots);
    let sessions = Searcher::open(&paths.data_dir.join(INDEX_FILE))
        .and_then(|s| s.latest_by_cwd())
        .unwrap_or_else(|e| {
            eprintln!("chasmd: cannot read the history for repositories: {e}");
            Vec::new()
        });
    let mut repos = join(registered, found, sessions);
    place(&db, config, &mut repos);
    let roots = (create_roots(config).into_iter())
        .map(|(path, profile)| RepoRoot {
            path: path.to_string_lossy().into_owned(),
            profile,
        })
        .collect();
    Ok(FetchBody::Repos { repos, roots })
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
        let found = scan(&[code.clone(), missing, other.clone()]);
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
        let home = fs::canonicalize(tmp.path()).unwrap();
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
        let root = fs::canonicalize(tmp.path()).unwrap();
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
        let found = scan(std::slice::from_ref(&code));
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
                ("checkle", None, true, None),
                ("chasm", Some("p1"), true, Some((Harness::Codex, 30))),
            ]
        );
    }

    #[test]
    fn each_repository_is_in_the_profile_its_sessions_would_run_in() {
        let tmp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        for dir in ["code/app", "work/acme/api", "elsewhere/tool"] {
            repo(&base.join(dir));
        }
        let yaml = format!(
            "profiles:\n  personal:\n    roots: [{0}/code]\n    default: true\n  work:\n    roots: [{0}/work]\n",
            base.display()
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
