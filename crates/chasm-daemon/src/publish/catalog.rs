//! Projects and their worktrees, read from git off the global actor's
//! thread.
//!
//! A path given to the catalog, from `chasm ctl project add` or a session's
//! working directory, registers the git project containing it in the
//! `projects` table, and its row and worktrees go to the global actor. A
//! path in no repository is left alone.
//!
//! A session's directory, or a path whose project the CLI asks for, is
//! loaded only if no worktree the catalog has listed holds it: it would
//! list the same worktrees again. A repository nested in that worktree is
//! loaded, as its own project. A waiting caller is told the project as last
//! listed.
//!
//! Worktree diff stats are read on a thread of their own after each load,
//! so a caller waiting on a load never waits on them. A project loaded again
//! before its stats are read has them read once, from the newer load. Its
//! worktrees then go to the [`pr`](super::pr) thread for their pull
//! requests.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::Duration;

use chasm_catalog::{Catalog, Tools, Worktree};
use chasm_protocol::{DiffStat, ProjectId, ProjectRow, WorktreeRow};
use rusqlite::{Connection, params};

use super::global::GlobalMsg;

/// Time for reading one worktree's diff stat.
const DIFF_TIMEOUT: Duration = Duration::from_secs(2);

/// What a load came to: the project's row and worktrees, queued for the
/// global actor.
pub type Loaded = Result<(ProjectRow, Vec<WorktreeRow>), String>;

/// A path for the catalog thread to load.
pub struct Load {
    pub path: PathBuf,
    /// Told once the project's rows are queued for the global actor, or
    /// why the path's project couldn't be read.
    pub done: Option<Done>,
    /// Skipped if a worktree the catalog has listed holds the path; `done`
    /// is then told the project's id.
    pub unless_listed: bool,
}

/// Whom a load tells what it came to.
pub enum Done {
    Rows(Sender<Loaded>),
    Id(Sender<Result<ProjectId, String>>),
}

impl Done {
    fn send(self, loaded: Loaded) {
        // A caller that stopped waiting needs nothing.
        match self {
            Done::Rows(tx) => drop(tx.send(loaded)),
            Done::Id(tx) => drop(tx.send(loaded.map(|(row, _)| row.id))),
        }
    }
}

impl Load {
    pub fn path(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            done: None,
            unless_listed: false,
        }
    }

    /// The path's project, unless a worktree the catalog has listed holds
    /// the path.
    pub fn unless_listed(path: impl Into<PathBuf>) -> Self {
        Self {
            unless_listed: true,
            ..Self::path(path)
        }
    }

    /// The path's project, `done` told once it is loaded.
    pub fn waited(path: impl Into<PathBuf>, done: Sender<Loaded>) -> Self {
        Self {
            done: Some(Done::Rows(done)),
            ..Self::path(path)
        }
    }

    /// The path's project's id, at once if a worktree the catalog has
    /// listed holds the path, else once the project is loaded.
    pub fn known(path: impl Into<PathBuf>, done: Sender<Result<ProjectId, String>>) -> Self {
        Self {
            done: Some(Done::Id(done)),
            ..Self::unless_listed(path)
        }
    }
}

/// A project as the catalog last listed it.
struct Listed {
    id: ProjectId,
    /// Its worktrees' directories, but for those git can prune.
    paths: Vec<PathBuf>,
}

/// Starts the catalog thread, which reads `chasm.sqlite` at `db_path`.
/// Paths are loaded in order, so a later load's rows are never overtaken
/// by an earlier one's.
pub fn spawn(
    db_path: PathBuf,
    global: Sender<GlobalMsg>,
    prs: Sender<super::pr::PrMsg>,
    rx: Receiver<Load>,
) {
    thread::spawn(move || {
        let db = match crate::db::open(&db_path) {
            Ok(db) => db,
            Err(e) => {
                eprintln!("chasmd: the project catalog cannot open the database: {e}");
                return;
            }
        };
        let tools = Tools::inherit();
        let diffs = spawn_diffs(tools.clone(), global.clone());
        let mut trees = super::trees::Trees::new(global.clone());
        // Each project as last listed, by common git dir.
        let mut listed: HashMap<PathBuf, Listed> = HashMap::new();
        while let Ok(load) = rx.recv() {
            let Load {
                path,
                done,
                unless_listed,
            } = load;
            if unless_listed && let Some(id) = listing(&listed, &path) {
                if let Some(Done::Id(done)) = done {
                    let _ = done.send(Ok(id.clone()));
                }
                continue;
            }
            let loaded = match register(&db, &tools, &path, &crate::profile::current_config()) {
                Ok((row, worktrees, catalog)) => {
                    let present: Vec<&Worktree> = catalog
                        .worktrees
                        .iter()
                        .enumerate()
                        .filter(|&(i, w)| checked_out(i, w))
                        .map(|(_, w)| w)
                        .collect();
                    let known = Listed {
                        id: row.id.clone(),
                        paths: present.iter().map(|w| w.path.clone()).collect(),
                    };
                    listed.insert(catalog.project.git_dir.clone(), known);
                    // The first is the main checkout, which stays.
                    let linked = present.iter().skip(1).map(|w| w.path.clone()).collect();
                    let registered = catalog.worktrees.len().saturating_sub(1);
                    trees.watch(
                        &catalog.project.git_dir,
                        &catalog.project.root,
                        linked,
                        registered,
                    );
                    let msg = GlobalMsg::Project {
                        row: row.clone(),
                        worktrees: worktrees.clone(),
                    };
                    if global.send(msg).is_err() {
                        return;
                    }
                    // After the rows, so their stats and pull requests find
                    // them.
                    let _ = prs.send(super::pr::PrMsg::Worktrees {
                        project: row.id.clone(),
                        root: catalog.project.root.clone(),
                        worktrees: worktrees
                            .iter()
                            .map(|w| (w.path.clone(), w.branch.clone()))
                            .collect(),
                    });
                    let _ = diffs.send((row.id.clone(), catalog));
                    Ok((row, worktrees))
                }
                Err(e) => Err(e),
            };
            if let Some(done) = done {
                done.send(loaded);
            }
        }
    });
}

/// The id of the `listed` project whose worktree holds `path`, a file by
/// its directory as [`Catalog::load`] resolves it: the deepest worktree
/// that still checks out that project's repository, if no repository is
/// nested between it and `path`.
fn listing<'a>(listed: &'a HashMap<PathBuf, Listed>, path: &Path) -> Option<&'a ProjectId> {
    let dir = if path.is_dir() { path } else { path.parent()? };
    let path = std::fs::canonicalize(dir).ok()?;
    let (id, worktree) = listed
        .iter()
        .flat_map(|(git_dir, known)| known.paths.iter().map(move |w| (git_dir, known, w)))
        .filter(|(git_dir, _, w)| path.starts_with(w) && checks_out(w, git_dir))
        .map(|(_, known, w)| (&known.id, w))
        .max_by_key(|(_, w)| w.components().count())?;
    let held = path
        .ancestors()
        .take_while(|dir| dir != worktree)
        .all(|dir| dir.join(".git").symlink_metadata().is_err());
    held.then_some(id)
}

/// Whether `worktree` is a checkout of the repository at `git_dir`: its
/// `.git` is that directory, or a `gitdir:` file pointing into it.
fn checks_out(worktree: &Path, git_dir: &Path) -> bool {
    let dot_git = worktree.join(".git");
    let target = match std::fs::read_to_string(&dot_git) {
        Ok(text) => match text.strip_prefix("gitdir:") {
            Some(to) => worktree.join(to.trim()),
            None => return false,
        },
        // A directory, or nothing, which canonicalize turns away.
        Err(_) => dot_git,
    };
    std::fs::canonicalize(target).is_ok_and(|t| t.starts_with(git_dir))
}

/// Starts the diff thread, which reads the diff stats and bases of each
/// loaded project's worktrees. Projects are read in the order they were first
/// queued, each from its latest queued load.
fn spawn_diffs(tools: Tools, global: Sender<GlobalMsg>) -> Sender<(ProjectId, Catalog)> {
    let (tx, rx) = mpsc::channel::<(ProjectId, Catalog)>();
    thread::spawn(move || {
        let mut unread: Vec<(ProjectId, Catalog)> = Vec::new();
        loop {
            if unread.is_empty() {
                let Ok(first) = rx.recv() else { return };
                unread.push(first);
            }
            loop {
                match rx.try_recv() {
                    Ok((project, catalog)) => {
                        match unread.iter_mut().find(|(id, _)| *id == project) {
                            Some(entry) => entry.1 = catalog,
                            None => unread.push((project, catalog)),
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            let (project, catalog) = unread.remove(0);
            let stats = catalog.diff_stats(&tools, DIFF_TIMEOUT);
            let diffs = catalog
                .worktrees
                .iter()
                .zip(stats)
                .filter(|(w, _)| !w.bare)
                .map(|(w, stat)| {
                    let stat = stat.map(|s| DiffStat {
                        files: s.files,
                        added: s.added,
                        deleted: s.deleted,
                    });
                    let base = chasm_worktree::land::base(&tools, &catalog.project, w);
                    (w.path.to_string_lossy().into_owned(), stat, base)
                })
                .collect();
            if global.send(GlobalMsg::Diffs { project, diffs }).is_err() {
                return;
            }
        }
    });
    tx
}

/// Whether the `i`th worktree git lists is a checkout to show: not bare,
/// and, but for the main checkout, its directory still there. One deleted
/// without git, even locked, is gone before git prunes it.
fn checked_out(i: usize, worktree: &Worktree) -> bool {
    !worktree.bare && (i == 0 || (worktree.prunable.is_none() && worktree.path.is_dir()))
}

/// Registers the project containing `path`, if not yet registered, in
/// the profile its root is in under `config` ([`crate::profile::seed`]),
/// and reads its worktrees. Their rows have no diff stats yet.
fn register(
    db: &Connection,
    tools: &Tools,
    path: &Path,
    config: &chasm_config::Config,
) -> Result<(ProjectRow, Vec<WorktreeRow>, Catalog), String> {
    let catalog = Catalog::load(tools, path).map_err(|e| e.to_string())?;
    let git_dir = catalog.project.git_dir.to_string_lossy().into_owned();
    let root = catalog.project.root.to_string_lossy().into_owned();
    let profile = crate::profile::seed(db, config, &catalog.project.root)?;
    db.execute(
        "INSERT INTO projects (project_id, common_git_dir, root, name, created_at, profile_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT (common_git_dir) DO UPDATE SET root = excluded.root, name = excluded.name \
         WHERE root IS NOT excluded.root OR name IS NOT excluded.name",
        params![
            ulid::Ulid::generate().to_string(),
            git_dir,
            root,
            catalog.project.name(),
            crate::now_ms(),
            profile
        ],
    )
    .map_err(|e| e.to_string())?;
    let row = db
        .query_row(
            "SELECT project_id, name, root, common_git_dir, last_harness, profile_id \
             FROM projects WHERE common_git_dir = ?1",
            [&git_dir],
            |r| {
                Ok(ProjectRow {
                    id: ProjectId(r.get(0)?),
                    name: r.get(1)?,
                    root: r.get(2)?,
                    common_git_dir: r.get(3)?,
                    last_harness: super::global::last_harness(r, 4)?,
                    profile: r.get(5)?,
                })
            },
        )
        .map_err(|e| e.to_string())?;
    let worktrees = catalog
        .worktrees
        .iter()
        .enumerate()
        .filter(|&(i, w)| checked_out(i, w))
        .map(|(i, w)| WorktreeRow {
            project: row.id.clone(),
            path: w.path.to_string_lossy().into_owned(),
            branch: w.branch_name().map(str::to_owned),
            head: w.head.clone(),
            main: i == 0,
            base: None,
            locked: w.locked.is_some(),
            prunable: w.prunable.is_some(),
            diff: None,
            pr: None,
        })
        .collect();
    Ok((row, worktrees, catalog))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_listed_worktree_holds_only_paths_with_no_repository_between() {
        let tmp = tempfile::tempdir().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        let git_dir = base.join("git");
        fs::create_dir_all(git_dir.join("worktrees").join("wt")).unwrap();
        let worktree = base.join("wt");
        let nested = worktree.join("sub").join("nested");
        fs::create_dir_all(nested.join("deeper")).unwrap();
        let known = Listed {
            id: ProjectId("p".into()),
            paths: vec![worktree.clone()],
        };
        let listed = HashMap::from([(git_dir.clone(), known)]);
        let held = |path: &Path| listing(&listed, path).is_some_and(|id| id.0 == "p");
        // Its checkout is gone: nothing is listed there any more.
        assert!(!held(&worktree.join("sub")));
        let pointing = |to: &Path| {
            let text = format!("gitdir: {}\n", to.display());
            fs::write(worktree.join(".git"), text).unwrap();
        };
        pointing(&git_dir.join("worktrees").join("wt"));
        assert!(held(&worktree));
        assert!(held(&worktree.join("sub")));
        // A file is held by its directory, even as a link from elsewhere.
        fs::write(worktree.join("sub").join("f"), "").unwrap();
        assert!(held(&worktree.join("sub").join("f")));
        fs::create_dir(base.join("out")).unwrap();
        std::os::unix::fs::symlink(worktree.join("sub").join("f"), base.join("out").join("f"))
            .unwrap();
        assert!(!held(&base.join("out").join("f")));
        fs::create_dir(nested.join(".git")).unwrap();
        assert!(!held(&nested));
        assert!(!held(&nested.join("deeper")));
        assert!(!held(&base));
        // Another repository's checkout now.
        fs::create_dir_all(base.join("other").join("worktrees").join("wt")).unwrap();
        pointing(&base.join("other").join("worktrees").join("wt"));
        assert!(!held(&worktree));
    }
}
