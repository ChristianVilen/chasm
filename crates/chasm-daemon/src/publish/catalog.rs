//! Projects and their worktrees, read from git off the global actor's
//! thread.
//!
//! A path given to the catalog, from `chasm ctl project add` or a session's
//! working directory, registers the git project containing it in the
//! `projects` table, and its row and worktrees go to the global actor. A
//! path in no repository is left alone.
//!
//! A session's directory is loaded only if no worktree the catalog has
//! listed holds it: it would list the same worktrees again. A repository
//! nested in that worktree is loaded, as its own project.
//!
//! Worktree diff stats are read on a thread of their own after each load,
//! so a caller waiting on a load never waits on them. A project loaded again
//! before its stats are read has them read once, from the newer load. Its
//! worktrees then go to the [`pr`](super::pr) thread for their pull
//! requests.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender, TryRecvError};
use std::thread;
use std::time::Duration;

use chasm_catalog::{Catalog, Tools};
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
    pub done: Option<Sender<Loaded>>,
    /// Skipped if a worktree the catalog has listed holds the path.
    pub unless_listed: bool,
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
            done: Some(done),
            ..Self::path(path)
        }
    }
}

/// Starts the catalog thread, which reads `chasm.sqlite` at `db_path`.
/// Paths are loaded in order, so a later load's rows are never overtaken
/// by an earlier one's.
pub fn spawn(
    db_path: PathBuf,
    global: Sender<GlobalMsg>,
    prs: Sender<super::pr::PrMsg>,
) -> Sender<Load> {
    let (tx, rx) = mpsc::channel::<Load>();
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
        // The worktrees of each project as last listed, by common git dir.
        let mut listed: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
        while let Ok(load) = rx.recv() {
            let Load {
                path,
                done,
                unless_listed,
            } = load;
            if unless_listed && listed_already(&listed, &path) {
                continue;
            }
            let loaded = match register(&db, &tools, &path) {
                Ok((row, worktrees, catalog)) => {
                    // A prunable worktree's directory is gone, or another
                    // repository's now.
                    let paths = catalog
                        .worktrees
                        .iter()
                        .filter(|w| !w.bare && w.prunable.is_none());
                    let paths = paths.map(|w| w.path.clone()).collect();
                    listed.insert(catalog.project.git_dir.clone(), paths);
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
                            .filter(|w| !w.prunable)
                            .map(|w| (w.path.clone(), w.branch.clone()))
                            .collect(),
                    });
                    let _ = diffs.send((row.id.clone(), catalog));
                    Ok((row, worktrees))
                }
                Err(e) => Err(e),
            };
            if let Some(done) = done {
                let _ = done.send(loaded);
            }
        }
    });
    tx
}

/// Whether the deepest of the `listed` worktrees that holds `path` holds
/// it with no repository nested between them, and is still a checkout.
fn listed_already(listed: &HashMap<PathBuf, Vec<PathBuf>>, path: &Path) -> bool {
    let Ok(path) = std::fs::canonicalize(path) else {
        return false;
    };
    let Some(worktree) = listed
        .values()
        .flatten()
        .filter(|w| path.starts_with(w))
        .max_by_key(|w| w.components().count())
    else {
        return false;
    };
    worktree.join(".git").symlink_metadata().is_ok()
        && path
            .ancestors()
            .take_while(|dir| dir != worktree)
            .all(|dir| dir.join(".git").symlink_metadata().is_err())
}

/// Starts the diff thread, which reads the diff stats of each loaded
/// project's worktrees. Projects are read in the order they were first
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
                    (w.path.to_string_lossy().into_owned(), stat)
                })
                .collect();
            if global.send(GlobalMsg::Diffs { project, diffs }).is_err() {
                return;
            }
        }
    });
    tx
}

/// Registers the project containing `path`, if not yet registered, and
/// reads its worktrees. Their rows have no diff stats yet.
fn register(
    db: &Connection,
    tools: &Tools,
    path: &Path,
) -> Result<(ProjectRow, Vec<WorktreeRow>, Catalog), String> {
    let catalog = Catalog::load(tools, path).map_err(|e| e.to_string())?;
    let git_dir = catalog.project.git_dir.to_string_lossy().into_owned();
    let root = catalog.project.root.to_string_lossy().into_owned();
    db.execute(
        "INSERT INTO projects (project_id, common_git_dir, root, name, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT (common_git_dir) DO UPDATE SET root = excluded.root, name = excluded.name \
         WHERE root IS NOT excluded.root OR name IS NOT excluded.name",
        params![
            ulid::Ulid::generate().to_string(),
            git_dir,
            root,
            catalog.project.name(),
            crate::now_ms()
        ],
    )
    .map_err(|e| e.to_string())?;
    let row = db
        .query_row(
            "SELECT project_id, name, root, common_git_dir, last_harness FROM projects \
             WHERE common_git_dir = ?1",
            [&git_dir],
            |r| {
                Ok(ProjectRow {
                    id: ProjectId(r.get(0)?),
                    name: r.get(1)?,
                    root: r.get(2)?,
                    common_git_dir: r.get(3)?,
                    last_harness: super::global::last_harness(r, 4)?,
                })
            },
        )
        .map_err(|e| e.to_string())?;
    let worktrees = catalog
        .worktrees
        .iter()
        .enumerate()
        .filter(|(_, w)| !w.bare)
        .map(|(i, w)| WorktreeRow {
            project: row.id.clone(),
            path: w.path.to_string_lossy().into_owned(),
            branch: w.branch_name().map(str::to_owned),
            head: w.head.clone(),
            main: i == 0,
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
        let worktree = base.join("wt");
        let nested = worktree.join("sub").join("nested");
        fs::create_dir_all(nested.join("deeper")).unwrap();
        let listed = HashMap::from([(base.join("git"), vec![worktree.clone()])]);
        // Its checkout is gone: nothing is listed there any more.
        assert!(!listed_already(&listed, &worktree.join("sub")));
        fs::write(worktree.join(".git"), "gitdir: elsewhere\n").unwrap();
        assert!(listed_already(&listed, &worktree));
        assert!(listed_already(&listed, &worktree.join("sub")));
        fs::create_dir(nested.join(".git")).unwrap();
        assert!(!listed_already(&listed, &nested));
        assert!(!listed_already(&listed, &nested.join("deeper")));
        assert!(!listed_already(&listed, &base));
    }
}
