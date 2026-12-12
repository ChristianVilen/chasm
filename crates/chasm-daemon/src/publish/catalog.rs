//! Projects and their worktrees, read from git off the global actor's
//! thread.
//!
//! A path given to the catalog, from `chasm ctl project add` or a session's
//! working directory, registers the git project containing it in the
//! `projects` table, and its row and worktrees go to the global actor. A
//! path in no repository is left alone, unless the load [opens](Load::open)
//! it: then the directory is registered as a [folder project](crate::folder),
//! and the home directory as the active profile's Home. A folder project
//! already registered at exactly the path is read without git, unless its
//! folder became a repository's main checkout since: it is that
//! repository's project from then on.
//!
//! A session's directory, or a path whose project the CLI asks for, is
//! loaded only if no worktree the catalog has listed holds it: it would
//! list the same worktrees again. A repository nested in that worktree is
//! loaded, as its own project. A waiting caller is told the project as last
//! listed.
//!
//! Worktree diff stats are read on a thread of their own after each load,
//! so a caller waiting on a load never waits on them. A project loaded again
//! before its stats are read has them read once, from the newer load. Each
//! load has a generation, given with its rows and its stats, so stats read
//! from a load older than the rows published are dropped. Its
//! worktrees then go to the [`pr`](super::pr) thread for their pull
//! requests.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use chasm_catalog::{Catalog, Tools, Worktree};
use chasm_protocol::{DiffStat, ProjectId, ProjectKind, ProjectRow, WorktreeRow};
use rusqlite::{Connection, OptionalExtension, params};

use super::global::{GlobalMsg, WorktreeDiffs};
use crate::watch::Watches;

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
    /// Registers the directory as a folder project if no repository holds
    /// it. Only an explicit open sets it: a session's directory never
    /// makes a folder project.
    pub open: bool,
    /// The registered project to read again, which names a Home of
    /// several at the same path.
    pub project: Option<ProjectId>,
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
            open: false,
            project: None,
        }
    }

    /// Registered project `id`, rooted at `root`, read again.
    pub fn project(id: ProjectId, root: impl Into<PathBuf>) -> Self {
        Self {
            project: Some(id),
            ..Self::path(root)
        }
    }

    /// The path's project, a folder project if no repository holds it,
    /// `done` told once it is loaded.
    pub fn opened(path: impl Into<PathBuf>, done: Sender<Loaded>) -> Self {
        Self {
            open: true,
            ..Self::waited(path, done)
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
    root: PathBuf,
    held: Vec<chasm_protocol::FormerCheckout>,
    stamps: Vec<CheckoutStamp>,
}

#[derive(PartialEq)]
struct CheckoutStamp {
    available: bool,
    vacant: bool,
    loose_ref: bool,
    packed: Option<std::time::SystemTime>,
}

/// Git's HEAD watcher doesn't cover a former directory or a branch that
/// isn't checked out. These stamps only invalidate the catalog. Git still
/// decides which branches exist.
fn checkout_stamps(git: &Path, held: &[chasm_protocol::FormerCheckout]) -> Vec<CheckoutStamp> {
    if held.is_empty() {
        return vec![];
    }
    let packed = git
        .join("packed-refs")
        .metadata()
        .and_then(|m| m.modified())
        .ok();
    held.iter()
        .map(|f| {
            let dir = Path::new(&f.path);
            let available = dir.symlink_metadata().is_ok_and(|m| m.is_dir())
                && dir.canonicalize().is_ok_and(|p| p == dir);
            CheckoutStamp {
                available,
                vacant: !available && chasm_worktree::create::vacant(dir),
                loose_ref: f
                    .branch
                    .as_ref()
                    .is_some_and(|b| git.join("refs/heads").join(b).is_file()),
                packed,
            }
        })
        .collect()
}

fn refresh_former(
    db: &Connection,
    listed: &mut HashMap<PathBuf, Listed>,
    changed: bool,
    global: &Sender<GlobalMsg>,
) {
    for (git, project) in listed {
        let mut reload = false;
        if changed {
            match held_checkouts(db, &project.id, &project.paths) {
                Ok(held) if held != project.held => {
                    project.held = held;
                    reload = true;
                }
                Err(e) => eprintln!("chasmd: reading checkout origins: {e}"),
                _ => {}
            }
        }
        let stamps = checkout_stamps(git, &project.held);
        if reload || stamps != project.stamps {
            project.stamps = stamps;
            let _ = global.send(GlobalMsg::Reload(project.root.clone()));
        }
    }
}

/// Starts the catalog thread, which reads `chasm.sqlite` at `db_path`.
/// Paths are loaded in order, so a later load's rows are never overtaken
/// by an earlier one's.
pub(crate) fn spawn(
    db_path: PathBuf,
    global: Sender<GlobalMsg>,
    prs: Sender<super::pr::PrMsg>,
    settings: Arc<crate::config::Settings>,
    watches: Arc<Watches>,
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
        let diffs = spawn_diffs(tools.clone(), watches, global.clone());
        let mut trees = super::trees::Trees::new(global.clone());
        // Each project as last listed, by common git dir.
        let mut listed: HashMap<PathBuf, Listed> = HashMap::new();
        let mut generation: u64 = 0;
        let mut checked = Instant::now();
        let mut version = None;
        loop {
            let interval = Duration::from_secs(1);
            if checked.elapsed() >= interval {
                let current = db
                    .query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
                    .ok();
                refresh_former(
                    &db,
                    &mut listed,
                    current.is_none() || version != current,
                    &global,
                );
                version = current;
                checked = Instant::now();
            }
            let load = match rx.recv_timeout(interval.saturating_sub(checked.elapsed())) {
                Ok(load) => load,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            let Load {
                path,
                done,
                unless_listed,
                open,
                project,
            } = load;
            if unless_listed && let Some(id) = listing(&listed, &path) {
                if let Some(Done::Id(done)) = done {
                    let _ = done.send(Ok(id.clone()));
                }
                continue;
            }
            let config = settings.config();
            let registered = register(&db, &tools, &path, open, project.as_ref(), &config);
            generation += 1;
            let loaded = match registered {
                // A folder project: no git to watch, diff or ask about pull
                // requests.
                Ok((row, worktrees, None)) => {
                    let msg = GlobalMsg::Project {
                        row: row.clone(),
                        worktrees: worktrees.clone(),
                        generation,
                    };
                    if global.send(msg).is_err() {
                        return;
                    }
                    Ok((row, worktrees))
                }
                Ok((mut row, worktrees, Some(catalog))) => {
                    if let Err(e) = remember_branches(&db, &row.id, &worktrees) {
                        eprintln!("chasmd: recording checkout branches: {e}");
                    }
                    let present: Vec<&Worktree> = catalog
                        .worktrees
                        .iter()
                        .enumerate()
                        .filter(|&(i, w)| checked_out(i, w))
                        .map(|(_, w)| w)
                        .collect();
                    let paths: Vec<_> = present.iter().map(|w| w.path.clone()).collect();
                    let held = held_checkouts(&db, &row.id, &paths).unwrap_or_else(|e| {
                        eprintln!("chasmd: reading former checkouts: {e}");
                        Vec::new()
                    });
                    let stamps = checkout_stamps(&catalog.project.git_dir, &held);
                    row.former.clone_from(&held);
                    let mut branches = None;
                    for (f, stamp) in row.former.iter_mut().zip(&stamps) {
                        f.available = stamp.available;
                        f.can_recreate = stamp.vacant
                            && f.branch.as_ref().is_some_and(|b| {
                                !catalog.worktrees.iter().any(|w| {
                                    w.path == Path::new(&f.path) || w.branch_name() == Some(b)
                                }) && branches
                                    .get_or_insert_with(|| {
                                        chasm_worktree::list::branches(&tools, &catalog.project)
                                            .unwrap_or_default()
                                    })
                                    .contains(b)
                            });
                    }
                    let known = Listed {
                        id: row.id.clone(),
                        paths,
                        root: catalog.project.root.clone(),
                        held,
                        stamps,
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
                        generation,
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
                    let _ = diffs.send((row.id.clone(), generation, catalog));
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

/// How often the diff thread looks for edits in the worktrees it follows.
const FOLLOW: Duration = Duration::from_millis(250);
/// The least time between two reads of a project's diff stats while its
/// files keep changing.
const REREAD: Duration = Duration::from_millis(600);

/// A loaded project the diff thread follows.
struct Followed {
    project: ProjectId,
    generation: u64,
    catalog: Catalog,
    /// The watcher's change counts of its worktrees as they were taken
    /// before the last read; `None` until it is read.
    stamps: Option<Vec<Option<u64>>>,
    read_at: Instant,
}

impl Followed {
    /// The change counts of the project's checkouts, watching them from
    /// now. A checkout that can't be watched has none.
    fn stamp(&self, tools: &Tools, watches: &Arc<Watches>) -> Vec<Option<u64>> {
        (self.catalog.worktrees.iter())
            .map(|w| {
                (!w.bare && w.path.is_dir())
                    .then(|| watches.stamp(tools, &w.path).ok())
                    .flatten()
            })
            .collect()
    }

    /// Whether the project is due a read: it was loaded again, or a file
    /// of one of its worktrees changed and the last read isn't just done.
    fn due(&self, tools: &Tools, watches: &Arc<Watches>) -> bool {
        match &self.stamps {
            None => true,
            Some(read) => self.read_at.elapsed() >= REREAD && *read != self.stamp(tools, watches),
        }
    }
}

/// Follows the project of a load, read from its latest.
fn queue(followed: &mut Vec<Followed>, (project, generation, catalog): (ProjectId, u64, Catalog)) {
    let fresh = Followed {
        project,
        generation,
        catalog,
        stamps: None,
        read_at: Instant::now(),
    };
    match followed.iter_mut().find(|f| f.project == fresh.project) {
        Some(entry) => *entry = fresh,
        None => followed.push(fresh),
    }
}

/// Starts the diff thread, which reads the diff stats and bases of each
/// loaded project's worktrees, and again, within a second, whenever a file
/// of one of them changes. Projects are read in the order they were first
/// queued, each from its latest queued load.
fn spawn_diffs(
    tools: Tools,
    watches: Arc<Watches>,
    global: Sender<GlobalMsg>,
) -> Sender<(ProjectId, u64, Catalog)> {
    let (tx, rx) = mpsc::channel::<(ProjectId, u64, Catalog)>();
    thread::spawn(move || {
        let mut followed: Vec<Followed> = Vec::new();
        loop {
            loop {
                match rx.try_recv() {
                    Ok(load) => queue(&mut followed, load),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            let Some(at) = followed.iter().position(|f| f.due(&tools, &watches)) else {
                match rx.recv_timeout(FOLLOW) {
                    Ok(load) => queue(&mut followed, load),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                continue;
            };
            let entry = &mut followed[at];
            // Taken before git runs, so an edit during the read is read
            // again.
            entry.stamps = Some(entry.stamp(&tools, &watches));
            entry.read_at = Instant::now();
            let catalog = &entry.catalog;
            let targets: Vec<_> = catalog
                .worktrees
                .iter()
                .map(|w| chasm_worktree::land::base(&tools, &catalog.project, w))
                .collect();
            let stats = catalog.diff_stats(&tools, DIFF_TIMEOUT, &targets);
            let diffs = catalog
                .worktrees
                .iter()
                .zip(stats)
                .zip(targets)
                .filter(|((w, _), _)| !w.bare)
                .map(|((w, stat), base)| {
                    let stat3 = |s: chasm_catalog::DiffStat| DiffStat {
                        files: s.files,
                        added: s.added,
                        deleted: s.deleted,
                    };
                    WorktreeDiffs {
                        path: w.path.to_string_lossy().into_owned(),
                        diff: stat.map(|s| stat3(s.branch)),
                        uncommitted: stat.map(|s| stat3(s.uncommitted)),
                        commits: stat.map_or(0, |s| s.commits),
                        base,
                    }
                })
                .collect();
            let msg = GlobalMsg::Diffs {
                project: entry.project.clone(),
                generation: entry.generation,
                diffs,
            };
            entry.read_at = Instant::now();
            if global.send(msg).is_err() {
                return;
            }
        }
    });
    tx
}

/// Record the branch independently of the directory name.
fn remember_branches(
    db: &Connection,
    project: &ProjectId,
    live: &[WorktreeRow],
) -> rusqlite::Result<()> {
    let tx = db.unchecked_transaction()?;
    for w in live.iter().filter(|w| !w.main) {
        tx.execute(
            "INSERT INTO checkout_history(project_id,path,branch) VALUES (?1,?2,?3)
            ON CONFLICT(project_id,path) DO UPDATE SET branch=excluded.branch, removed=0
            WHERE branch IS NOT excluded.branch OR removed=1",
            params![project.0, w.path, w.branch],
        )?;
    }
    tx.commit()
}

/// Archived sessions retain their origins for restoration without keeping
/// their former directories in the active set.
fn held_checkouts(
    db: &Connection,
    project: &ProjectId,
    live: &[PathBuf],
) -> rusqlite::Result<Vec<chasm_protocol::FormerCheckout>> {
    let mut former: Vec<chasm_protocol::FormerCheckout> = Vec::new();
    let mut stmt = db.prepare_cached(
        "WITH active AS (
          SELECT o.session_id,o.path FROM checkout_origins o
          JOIN sessions s ON s.session_id=o.session_id
          LEFT JOIN dispositions d ON d.session_id=s.session_id
          WHERE o.project_id=?1 AND d.kind IS NOT 'archived'
        ), held(path) AS (
          SELECT path FROM active
          UNION SELECT worktree FROM worktree_layouts WHERE project_id=?1 AND body IS NOT NULL
        )
        SELECT held.path, h.branch, coalesce(h.removed,0), o.session_id FROM held
        LEFT JOIN checkout_history h ON h.project_id=?1 AND h.path=held.path
        LEFT JOIN active o ON o.path=held.path
        ORDER BY held.path,o.session_id",
    )?;
    let mut rows = stmt.query([&project.0])?;
    while let Some(r) = rows.next()? {
        let path: String = r.get(0)?;
        if live.iter().any(|w| w == Path::new(&path)) {
            continue;
        }
        if former.last().is_none_or(|f| f.path != path) {
            former.push(chasm_protocol::FormerCheckout {
                path,
                branch: r.get(1)?,
                sessions: Vec::new(),
                removed: r.get(2)?,
                available: false,
                can_recreate: false,
            });
        }
        if let Some(id) = r
            .get::<_, Option<String>>(3)?
            .and_then(|id| id.parse().ok())
        {
            former.last_mut().expect("held checkout").sessions.push(id);
        }
    }
    Ok(former)
}

/// Whether the `i`th worktree git lists is a checkout to show: not bare,
/// and, but for the main checkout, its directory still there. One deleted
/// without git, even locked, is gone before git prunes it.
fn checked_out(i: usize, worktree: &Worktree) -> bool {
    !worktree.bare && (i == 0 || (worktree.prunable.is_none() && worktree.path.is_dir()))
}

/// Registers the project containing `path`, if not yet registered, in
/// the profile its root is in under `config` ([`crate::profile::seed`]),
/// and reads its worktrees. Their rows have no diff stats yet. A folder
/// project's rows come with no catalog. `open` and `project` are
/// [`Load`]'s.
fn register(
    db: &Connection,
    tools: &Tools,
    path: &Path,
    open: bool,
    project: Option<&ProjectId>,
    config: &chasm_config::Config,
) -> Result<(ProjectRow, Vec<WorktreeRow>, Option<Catalog>), String> {
    path.symlink_metadata()
        .map_err(|e| format!("resolve {}: {e}", path.display()))?;
    let dir = if path.is_dir() {
        crate::profile::canonical(path)
    } else {
        // A file is resolved from its directory, as the catalog does.
        path.parent()
            .map(crate::profile::canonical)
            .unwrap_or_else(|| path.to_owned())
    };
    if let Some(row) = folder_at(db, config, &dir, project)? {
        // Its folder is a repository's main checkout now, as after git
        // init: the project is that repository's, under the same id.
        if row.kind == ProjectKind::Folder
            && Path::new(&row.root).join(".git").exists()
            && let Ok(catalog) = Catalog::load(tools, Path::new(&row.root))
            && catalog.project.root == Path::new(&row.root)
        {
            db.execute(
                "UPDATE projects SET kind = 'git', common_git_dir = ?1 WHERE project_id = ?2",
                params![catalog.project.git_dir.to_string_lossy(), row.id.0],
            )
            .map_err(|e| e.to_string())?;
            return registered(db, config, catalog);
        }
        let worktree = folder_worktree(&row);
        return Ok((row, vec![worktree], None));
    }
    // The home directory is only ever Home, opened: never a git project,
    // even with a repository there.
    if crate::folder::is_home(&dir) {
        if !open {
            return Err("the home directory is a project only once Home is opened".into());
        }
        let row = new_folder(db, config, &dir, ProjectKind::Home)?;
        let worktree = folder_worktree(&row);
        return Ok((row, vec![worktree], None));
    }
    let loaded = Catalog::load(tools, path);
    let at_home = loaded
        .as_ref()
        .is_ok_and(|c| crate::folder::is_home(&crate::profile::canonical(&c.project.root)));
    match loaded {
        Ok(catalog) if !at_home => registered(db, config, catalog),
        Ok(_) | Err(chasm_catalog::CatalogError::NotARepository { .. }) if open && path.is_dir() => {
            let row = new_folder(db, config, &dir, ProjectKind::Folder)?;
            let worktree = folder_worktree(&row);
            Ok((row, vec![worktree], None))
        }
        Ok(catalog) => Err(format!(
            "{} is in the home directory's repository, which chasm leaves alone",
            catalog.project.root.display()
        )),
        Err(e) => Err(e.to_string()),
    }
}

/// Registers the repository of `catalog`, if not yet registered, and
/// reads its rows.
fn registered(
    db: &Connection,
    config: &chasm_config::Config,
    catalog: Catalog,
) -> Result<(ProjectRow, Vec<WorktreeRow>, Option<Catalog>), String> {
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
    let row = project_where(db, "common_git_dir = ?1", &git_dir)?
        .ok_or_else(|| format!("project {git_dir} is gone"))?;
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
            uncommitted: None,
            commits: 0,
            pr: None,
        })
        .collect();
    Ok((row, worktrees, Some(catalog)))
}

/// The folder project registered at exactly `dir`, or `project` if it is
/// a folder project: for the home directory, the active profile's Home.
fn folder_at(
    db: &Connection,
    config: &chasm_config::Config,
    dir: &Path,
    project: Option<&ProjectId>,
) -> Result<Option<ProjectRow>, String> {
    if let Some(id) = project {
        return project_where(db, "project_id = ?1 AND kind <> 'git'", &id.0);
    }
    if crate::folder::is_home(dir) {
        let active = crate::profile::active(db, config).map_err(|e| e.to_string())?;
        return project_where(db, "kind = 'home' AND profile_id = ?1", &active);
    }
    project_where(db, "kind = 'folder' AND root = ?1", &dir.to_string_lossy())
}

/// Registers `dir` as a folder project of `kind`, if it isn't one: Home
/// in the active profile, another in the profile its place is in.
fn new_folder(
    db: &Connection,
    config: &chasm_config::Config,
    dir: &Path,
    kind: ProjectKind,
) -> Result<ProjectRow, String> {
    let (name, profile) = match kind {
        ProjectKind::Home => (
            "Home".to_owned(),
            Some(crate::profile::active(db, config).map_err(|e| e.to_string())?),
        ),
        _ => (
            dir.file_name()
                .map_or_else(|| dir.to_string_lossy(), |n| n.to_string_lossy())
                .into_owned(),
            crate::profile::seed(db, config, dir)?,
        ),
    };
    let root = dir.to_string_lossy().into_owned();
    db.execute(
        "INSERT INTO projects (project_id, kind, root, name, created_at, profile_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT DO NOTHING",
        params![
            ulid::Ulid::generate().to_string(),
            crate::folder::kind_text(kind),
            root,
            name,
            crate::now_ms(),
            profile
        ],
    )
    .map_err(|e| e.to_string())?;
    folder_at(db, config, dir, None)?.ok_or_else(|| format!("{root} has no project"))
}

/// The one worktree of folder project `row`: its folder, with no branch.
fn folder_worktree(row: &ProjectRow) -> WorktreeRow {
    WorktreeRow {
        project: row.id.clone(),
        path: row.root.clone(),
        branch: None,
        head: None,
        main: true,
        base: None,
        locked: false,
        prunable: false,
        diff: None,
        uncommitted: None,
        commits: 0,
        pr: None,
    }
}

/// The registered project whose row matches `filter`, a condition on
/// `?1`, `value`.
fn project_where(db: &Connection, filter: &str, value: &str) -> Result<Option<ProjectRow>, String> {
    db.query_row(
        &format!(
            "SELECT {} FROM projects WHERE {filter}",
            super::global::PROJECT_COLUMNS
        ),
        [value],
        super::global::project_row,
    )
    .optional()
    .map_err(|e| e.to_string())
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
            root: base.clone(),
            held: vec![],
            stamps: vec![],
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
