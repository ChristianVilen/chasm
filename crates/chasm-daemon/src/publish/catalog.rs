//! Projects and their worktrees, read from git off the global actor's
//! thread.
//!
//! A path given to the catalog, from `chasm ctl project add` or a session's
//! working directory, registers the git project containing it in the
//! `projects` table, and its row and worktrees go to the global actor. A
//! path in no repository is left alone.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::thread;

use chasm_catalog::{Catalog, Tools};
use chasm_protocol::{ProjectId, ProjectRow, WorktreeRow};
use rusqlite::{Connection, params};

use super::global::GlobalMsg;

/// What a load came to: the project's row and worktrees, queued for the
/// global actor.
pub type Loaded = Result<(ProjectRow, Vec<WorktreeRow>), String>;

/// A path for the catalog thread to load.
pub struct Load {
    pub path: PathBuf,
    /// Told once the project's rows are queued for the global actor, or
    /// why the path's project couldn't be read.
    pub done: Option<Sender<Loaded>>,
}

impl Load {
    pub fn path(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            done: None,
        }
    }
}

/// Starts the catalog thread, which reads `chasm.sqlite` at `db_path`.
/// Paths are loaded in order, so a later load's rows are never overtaken
/// by an earlier one's.
pub fn spawn(db_path: PathBuf, global: Sender<GlobalMsg>) -> Sender<Load> {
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
        while let Ok(Load { path, done }) = rx.recv() {
            let loaded = register(&db, &tools, &path);
            if let Ok((row, worktrees)) = &loaded {
                let msg = GlobalMsg::Project {
                    row: row.clone(),
                    worktrees: worktrees.clone(),
                };
                if global.send(msg).is_err() {
                    return;
                }
            }
            if let Some(done) = done {
                let _ = done.send(loaded);
            }
        }
    });
    tx
}

/// Registers the project containing `path`, if not yet registered, and
/// reads its worktrees.
pub fn register(
    db: &Connection,
    tools: &Tools,
    path: &Path,
) -> Result<(ProjectRow, Vec<WorktreeRow>), String> {
    let catalog = Catalog::load(tools, path).map_err(|e| e.to_string())?;
    let git_dir = catalog.project.git_dir.to_string_lossy().into_owned();
    let root = catalog.project.root.to_string_lossy().into_owned();
    db.execute(
        "INSERT INTO projects (project_id, common_git_dir, root, name, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT (common_git_dir) DO UPDATE SET root = excluded.root, name = excluded.name",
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
            "SELECT project_id, name, root, common_git_dir FROM projects \
             WHERE common_git_dir = ?1",
            [&git_dir],
            |r| {
                Ok(ProjectRow {
                    id: ProjectId(r.get(0)?),
                    name: r.get(1)?,
                    root: r.get(2)?,
                    common_git_dir: r.get(3)?,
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
        })
        .collect();
    Ok((row, worktrees))
}
