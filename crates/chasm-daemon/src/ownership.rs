//! Which profile owns what: moving a project to another profile, choosing
//! the profile of a place outside every profile's roots, and listing both
//! (`chasm ctl profile`).
//!
//! A project's profile ([`crate::profile::of_project`]) is that of its new
//! sessions, shells, hooks and `gh` runs. Moving it changes no session:
//! each keeps the profile it started in, whose accounts its agent's
//! conversation is in. A project moves only while nothing of it works in
//! the profile it leaves: no agent's turn or task runs, and no shell or
//! worktree operation is open.

use std::collections::BTreeSet;
use std::path::Path;

use chasm_config::Config;
use chasm_model::{TaskStatus, TurnState};
use chasm_protocol::ProjectId;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::Shared;
use crate::profile::{self, Profile};

/// What `chasm ctl profile list` prints.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// The configured profiles, by ID; none without profiles.
    pub profiles: Vec<String>,
    /// Each project's root and profile, `None` while it's yet to be
    /// chosen.
    pub projects: Vec<(String, Option<String>)>,
    /// Each place a profile was chosen for, and the profile.
    pub places: Vec<(String, String)>,
    pub unknown: Unknown,
}

/// Rows owned by a profile the config doesn't have, as one removed or
/// renamed leaves them: they open nothing until it's back, or moved.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unknown {
    pub sessions: u64,
    pub projects: u64,
    pub places: u64,
    /// The profile IDs they name.
    pub ids: Vec<String>,
}

impl Unknown {
    pub fn is_empty(&self) -> bool {
        self.sessions + self.projects + self.places == 0
    }
}

/// The profile IDs `config` has: just the implicit one without profiles.
pub(crate) fn known(config: &Config) -> BTreeSet<String> {
    match &config.profiles {
        None => BTreeSet::from([chasm_config::IMPLICIT_PROFILE.to_owned()]),
        Some(profiles) => profiles.iter().map(|p| p.id.clone()).collect(),
    }
}

/// The rows of `db` owned by a profile `config` doesn't have.
pub fn unknown(db: &Connection, config: &Config) -> rusqlite::Result<Unknown> {
    let known = known(config);
    let mut unknown = Unknown::default();
    let mut ids = BTreeSet::new();
    for (table, count) in [
        ("sessions", &mut unknown.sessions),
        ("projects", &mut unknown.projects),
        ("place_profiles", &mut unknown.places),
    ] {
        let mut stmt = db.prepare(&format!(
            "SELECT profile_id, count(*) FROM {table} \
             WHERE profile_id IS NOT NULL GROUP BY profile_id"
        ))?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u64>(1)?)))?;
        for row in rows {
            let (id, n) = row?;
            if !known.contains(&id) {
                *count += n;
                ids.insert(id);
            }
        }
    }
    unknown.ids = ids.into_iter().collect();
    Ok(unknown)
}

/// [`unknown`] of the database at `path`, opened only to read; `None` if
/// there is none, or it is too old to have profiles.
pub fn unknown_at(path: &Path, config: &Config) -> Option<Unknown> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    unknown(&db, config).ok()
}

/// The profiles, projects and places of `db` under `config`.
pub(crate) fn report(db: &Connection, config: &Config) -> rusqlite::Result<Report> {
    // Each profile's Home is its own: none is listed.
    let mut projects =
        db.prepare("SELECT root, profile_id FROM projects WHERE kind <> 'home' ORDER BY root")?;
    let projects = projects
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut places = db.prepare("SELECT path, profile_id FROM place_profiles ORDER BY path")?;
    let places = places
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Report {
        profiles: (config.profiles.iter().flatten())
            .map(|p| p.id.clone())
            .collect(),
        projects,
        places,
        unknown: unknown(db, config)?,
    })
}

/// The configured profile `id`; `Err` without profiles.
fn configured(config: &Config, id: &str) -> Result<Profile, String> {
    if config.profiles.is_none() {
        return Err("no profiles are configured".into());
    }
    Profile::resolve(config, id)
}

/// A registered project: its ID, root, common git directory (`None` for a
/// folder project) and profile.
struct Held {
    project: String,
    root: String,
    common: Option<String>,
    profile: Option<String>,
}

/// The registered project holding `dir`, canonical, whose repository's
/// common git directory is `common`: that repository's, else the folder
/// project whose folder `dir` is. Home is no project here: each profile
/// has its own.
fn project_holding(
    db: &Connection,
    dir: &Path,
    common: Option<&Path>,
) -> Result<Option<Held>, String> {
    match common {
        Some(common) => held(db, "common_git_dir = ?1", &common.to_string_lossy()),
        None => held(db, "kind = 'folder' AND root = ?1", &dir.to_string_lossy()),
    }
}

/// The registered project whose row matches `filter`, a condition on
/// `?1`, `value`.
fn held(db: &Connection, filter: &str, value: &str) -> Result<Option<Held>, String> {
    db.query_row(
        &format!(
            "SELECT project_id, root, common_git_dir, profile_id FROM projects \
             WHERE {filter}"
        ),
        [value],
        |r| {
            Ok(Held {
                project: r.get(0)?,
                root: r.get(1)?,
                common: r.get(2)?,
                profile: r.get(3)?,
            })
        },
    )
    .optional()
    .map_err(|e| format!("cannot read the projects: {e}"))
}

/// What a project move changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Moved {
    pub root: String,
    pub from: Option<String>,
    pub to: String,
}

/// Moves the project holding `dir` to profile `to`, if nothing of it is
/// at work ([`self`]).
pub(crate) fn move_project(shared: &Shared, dir: &Path, to: &str) -> Result<Moved, String> {
    let dir = profile::canonical(dir);
    if crate::folder::is_home(&dir) {
        return Err("Home is each profile's own, so it can't move to another".into());
    }
    let common = profile::common_git_dir(&dir);
    let held = project_holding(&shared.db(), &dir, common.as_deref())?.ok_or_else(|| {
        format!(
            "{} is in no project chasm knows; add it with chasm ctl project add",
            dir.display()
        )
    })?;
    move_held(shared, held, to)
}

/// Moves project `held` to profile `to`, if nothing of it is at work.
fn move_held(shared: &Shared, held: Held, to: &str) -> Result<Moved, String> {
    let config = shared.settings.config();
    let to = configured(&config, to)?.id;
    if let Some(session) = working_session(shared, &held)? {
        return Err(format!(
            "session {session} of the project is at work; move it once it's idle"
        ));
    }
    let mut db = shared.db();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    // In the transaction a new shell or operation would be recorded in.
    if let Some(why) = open(&tx, &held.project).map_err(|e| e.to_string())? {
        return Err(format!("{why}; move the project once it's closed"));
    }
    let from: Option<String> = tx
        .query_row(
            "SELECT profile_id FROM projects WHERE project_id = ?1",
            [&held.project],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let moved = Moved {
        root: held.root,
        from,
        to,
    };
    if moved.from.as_deref() == Some(&moved.to) {
        return Ok(moved);
    }
    tx.execute(
        "UPDATE projects SET profile_id = ?1 WHERE project_id = ?2",
        params![moved.to, held.project],
    )
    .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    drop(db);
    shared.project_moved(ProjectId(held.project));
    Ok(moved)
}

/// What of `project` that runs in its profile is open: a shell or a
/// worktree operation.
fn open(db: &Connection, project: &str) -> rusqlite::Result<Option<&'static str>> {
    let open = |sql: &str| -> rusqlite::Result<bool> {
        db.query_row(sql, [project], |r| r.get::<_, bool>(0))
    };
    if open("SELECT EXISTS (SELECT 1 FROM terminals WHERE project_id = ?1 AND closed_at IS NULL)")?
    {
        return Ok(Some("a shell of the project is open"));
    }
    if open("SELECT EXISTS (SELECT 1 FROM worktree_ops WHERE project_id = ?1)")? {
        return Ok(Some("a worktree operation of the project is under way"));
    }
    Ok(None)
}

/// A session in project `held` whose agent is at work: a turn or task
/// runs, or a request waits on the user.
fn working_session(shared: &Shared, held: &Held) -> Result<Option<String>, String> {
    let live: Vec<(String, String)> = {
        let db = shared.db();
        let mut stmt = db
            .prepare(
                "SELECT s.session_id, s.cwd FROM sessions s \
                 WHERE s.current_run IS NOT NULL \
                 AND NOT EXISTS (SELECT 1 FROM runs r \
                     WHERE r.session_id = s.session_id AND r.run_id = s.current_run)",
            )
            .map_err(|e| e.to_string())?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .and_then(Iterator::collect)
            .map_err(|e| e.to_string())?
    };
    for (session, cwd) in live {
        let cwd = profile::canonical(Path::new(&cwd));
        let theirs = match &held.common {
            Some(common) => profile::common_git_dir(&cwd).is_some_and(|c| c == Path::new(common)),
            // A folder project's sessions are those in its folder.
            None => cwd == Path::new(&held.root),
        };
        if !theirs {
            continue;
        }
        let live = shared.engine().live(&session)?;
        if matches!(live.turn, TurnState::Running { .. })
            || !live.open_requests.is_empty()
            || live.tasks.iter().any(|t| t.status == TaskStatus::Running)
        {
            return Ok(Some(session));
        }
    }
    Ok(None)
}

/// What choosing a place's profile changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Placed {
    /// The project rooted there, which had no profile yet, is the
    /// profile's.
    Project { root: String },
    /// New sessions and shells in the place, and the projects registered
    /// there, are the profile's.
    Place { path: String },
}

/// Chooses profile `to` for `dir`: for the project holding it if that has
/// no profile yet, else for the place, or the main checkout of the
/// repository holding it. A place a profile's roots hold, or a project
/// with a profile, refuses: that's [`move_project`]'s.
pub(crate) fn place(shared: &Shared, dir: &Path, to: &str) -> Result<Placed, String> {
    let config = shared.settings.config();
    let to = configured(&config, to)?.id;
    let dir = std::fs::canonicalize(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if !dir.is_dir() {
        return Err(format!("{} is not a directory", dir.display()));
    }
    let common = profile::common_git_dir(&dir);
    // A repository chasm doesn't know yet is registered at its main
    // checkout, which the choice is for.
    let path =
        profile::main_checkout(common.as_deref()).map_or_else(|| dir.clone(), Path::to_owned);
    let profiles = config.profiles.as_deref().unwrap_or_default();
    let rooted = profile::by_roots(profiles, &path)
        .flatten()
        .map(str::to_owned);
    // A place there would hold every directory under it.
    if crate::folder::is_home(&dir) {
        return Err("the home directory can't be placed: each profile has its own Home".into());
    }
    let db = shared.db();
    let holding = project_holding(&db, &dir, common.as_deref())?;
    if let Some(held) = holding {
        return match held.profile {
            None => {
                let set = db
                    .execute(
                        "UPDATE projects SET profile_id = ?1 \
                         WHERE project_id = ?2 AND profile_id IS NULL",
                        params![to, held.project],
                    )
                    .map_err(|e| e.to_string())?;
                drop(db);
                if set == 0 {
                    return Err(format!(
                        "{} has a profile now; see chasm ctl profile list",
                        held.root
                    ));
                }
                shared.project_moved(ProjectId(held.project));
                Ok(Placed::Project { root: held.root })
            }
            Some(id) if id == to => Ok(Placed::Project { root: held.root }),
            Some(id) => Err(format!(
                "{root} is a project of profile {id}; move it with chasm ctl profile move {root} {to}",
                root = held.root
            )),
        };
    }
    match rooted {
        Some(id) if id != to => {
            return Err(format!(
                "{} is in the roots of profile {id}; its roots decide",
                path.display()
            ));
        }
        Some(_) => {
            return Ok(Placed::Place {
                path: path_text(&path),
            });
        }
        None => {}
    }
    db.execute(
        "INSERT INTO place_profiles (path, profile_id, assigned_at) VALUES (?1, ?2, ?3) \
         ON CONFLICT (path) DO UPDATE SET profile_id = excluded.profile_id, \
         assigned_at = excluded.assigned_at",
        params![path_text(&path), to, crate::now_ms()],
    )
    .map_err(|e| e.to_string())?;
    Ok(Placed::Place {
        path: path_text(&path),
    })
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// One line saying what of `unknown` there is, and how to own it again.
pub fn describe(unknown: &Unknown) -> String {
    format!(
        "{} sessions, {} projects and {} places belong to profiles not in the config ({}); \
         add the profile back, or move the projects with chasm ctl profile move",
        unknown.sessions,
        unknown.projects,
        unknown.places,
        unknown.ids.join(", ")
    )
}

/// Carries out `MoveProjectProfile` and `AssignPlaceProfile`.
pub(crate) fn act(
    shared: &std::sync::Arc<Shared>,
    _: chasm_protocol::ActionId,
    action: &chasm_protocol::Action,
) -> Result<(), chasm_protocol::Rejection> {
    use chasm_protocol::{Action, Rejection};
    let refused = |reason| Rejection::CannotChangeProfile { reason };
    let known = |profile: &String| known(&shared.settings.config()).contains(profile);
    match action {
        Action::MoveProjectProfile { project, profile } => {
            let held = held(
                &shared.db(),
                "project_id = ?1 AND kind <> 'home'",
                &project.0,
            )
            .map_err(refused)?
            .ok_or(Rejection::NotFound {})?;
            if !known(profile) {
                return Err(Rejection::NotFound {});
            }
            move_held(shared, held, profile).map(drop).map_err(refused)
        }
        Action::AssignPlaceProfile { path, profile } => {
            if !known(profile) {
                return Err(Rejection::NotFound {});
            }
            place(shared, Path::new(path), profile)
                .map(drop)
                .map_err(refused)
        }
        _ => Err(Rejection::Unsupported {}),
    }
}
