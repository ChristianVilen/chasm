//! The worktree a run gets when its automation works in new ones.
//!
//! It is made from the main branch before the run's chat ([`make`]), at a
//! path no other run ever has: the chat stays there for good, so a reply
//! after the worktree went brings it back at that path ([`ensure`]).
//!
//! Once a run is over chasmd looks at what it left ([`tend`]). Nothing means
//! that the next run may start and the worktree goes, as soon as nobody is
//! at work in it ([`in_use`]). Files changed, or commits that are in no main
//! branch and in no merged pull request, hold up the next run until they are
//! merged or the worktree is gone, however that came about. What git can't
//! tell counts as changes. It is looked at again every [`LOOK_EVERY`], once
//! its worktree has nothing of its own any more or its pull request changes
//! ([`elsewhere`]), and before a due time counts as skipped ([`looked`]).
//!
//! Work on one run's worktree takes its [`Hold`], so that a reply never
//! starts in one that is going.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use chasm_catalog::{Project, Tools, github};
use chasm_model::SessionId;
use chasm_protocol::{
    AutomationId, AutomationLeft, AutomationRunId, HeartbeatEnd, ProjectId, SessionRole,
    WorktreeAgent, WorktreeInspection, WorktreeOpKind, WorktreeRef,
};
use chasm_worktree::create::{CreatePlan, Source};
use chasm_worktree::inspect::{Inspection, Token};
use chasm_worktree::own::{self, There};
use chasm_worktree::snapshot::{self, Snapshot};
use chasm_worktree::{StepCtx, fetch, inspect, merge};
use rusqlite::{Connection, OptionalExtension, params};

use super::{notices, over, store};
use crate::publish::pr;
use crate::worktree::{NotRun, forget_own, make_own, project_of, remove_own, tools_for};
use crate::{Shared, now_ms};

/// How often what a run left is looked at again.
const LOOK_EVERY: i64 = 10 * 60_000;
/// How often the worktree of a run going on is checked to be there.
const THERE_EVERY: i64 = 60_000;
/// The first wait before removing one that was in use is tried again; it
/// doubles up to [`LOOK_EVERY`].
const RETRY: i64 = 30_000;
/// How long the agent's process gets to stop before its work is looked at.
const STOP_WAIT: Duration = Duration::from_secs(30);
/// How long a due time waits for a look.
const DUE_WAIT: Duration = Duration::from_secs(60);
/// How the remote is asked for its main branch: what was merged a moment ago
/// counts.
const FETCH: fetch::Ask = fetch::Ask {
    fresh: Duration::ZERO,
    ..fetch::FOR_CREATE
};
/// The most of an automation's name its branches have.
const SLUG_MAX: usize = 40;

/// What chasmd knows of runs' worktrees beside their rows.
#[derive(Default)]
pub(crate) struct Trees {
    /// The runs whose worktree is being worked on.
    busy: Mutex<HashSet<String>>,
    freed: Condvar,
    next: Mutex<HashMap<String, Next>>,
    /// The due times that wait for a look, by run, and since when.
    due: Mutex<HashMap<String, (i64, Instant)>>,
    /// Held from choosing a new worktree's path until that is recorded.
    choosing: Mutex<()>,
}

/// When a run's worktree is looked at next.
#[derive(Clone, Copy)]
enum Next {
    At {
        at: i64,
        wait: i64,
        /// It is only kept because it is in use.
        in_use: bool,
    },
    /// It is looked at now.
    Looking {
        /// A look was asked for since.
        again: bool,
        /// Someone went elsewhere, or an agent was done, since.
        left: bool,
    },
}

/// Has `run` looked at at once, or once more if it is being looked at.
fn ask(next: &mut HashMap<String, Next>, run: &str) {
    match next.get_mut(run) {
        Some(Next::Looking { again, .. }) => *again = true,
        _ => drop(next.remove(run)),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// The right to work on a run's worktree, one at a time.
pub(super) struct Hold {
    shared: Arc<Shared>,
    run: String,
}

impl Hold {
    pub(super) fn try_begin(shared: &Arc<Shared>, run: &str) -> Option<Self> {
        lock(&shared.trees.busy)
            .insert(run.to_owned())
            .then(|| Self::of(shared, run))
    }

    pub(super) fn begin(shared: &Arc<Shared>, run: &str) -> Self {
        let mut busy = lock(&shared.trees.busy);
        while !busy.insert(run.to_owned()) {
            busy = (shared.trees.freed.wait(busy)).unwrap_or_else(|e| e.into_inner());
        }
        Self::of(shared, run)
    }

    fn of(shared: &Arc<Shared>, run: &str) -> Self {
        Self {
            shared: shared.clone(),
            run: run.to_owned(),
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        lock(&self.shared.trees.busy).remove(&self.run);
        self.shared.trees.freed.notify_all();
    }
}

/// A run's worktree, as its row has it.
struct Tree {
    run: String,
    /// Its chat, unless that moved to another directory.
    session: Option<SessionId>,
    project: ProjectId,
    path: PathBuf,
    made_branch: String,
    /// Where it was last seen.
    branch: Option<String>,
    head: Option<String>,
    made_ms: i64,
    gone: bool,
    ended: bool,
    released: bool,
    /// It was brought back, by a reply or the user.
    back: bool,
    /// What it left was looked at.
    looked: bool,
}

/// The run `which`, a condition on one parameter, names, if it has a
/// worktree.
fn tree(db: &Connection, which: &str, of: &str) -> rusqlite::Result<Option<Tree>> {
    db.prepare_cached(&format!(
        "SELECT run_id, session_id, definition, worktree, made_branch, branch, head, made_ms, \
         gone_ms, ended_ms, released_ms, \
         (SELECT cwd FROM sessions s WHERE s.session_id = automation_runs.session_id), \
         looked_ms, held OR coalesce(made_ms > released_ms, 0) \
         FROM automation_runs WHERE worktree IS NOT NULL AND {which} = ?1"
    ))?
    .query_row([of], |r| {
        let set = |i| r.get::<_, Option<i64>>(i).map(|at| at.is_some());
        let definition: String = r.get(2)?;
        let path = PathBuf::from(r.get::<_, String>(3)?);
        let cwd: Option<String> = r.get(11)?;
        Ok(Tree {
            run: r.get(0)?,
            session: (r.get::<_, Option<String>>(1)?)
                .filter(|_| cwd.is_some_and(|cwd| Path::new(&cwd).starts_with(&path)))
                .and_then(|s| s.parse().ok()),
            project: store::parsed::<store::Definition>(&definition)?.project,
            path,
            made_branch: r.get(4)?,
            branch: r.get(5)?,
            head: r.get(6)?,
            made_ms: r.get::<_, Option<i64>>(7)?.unwrap_or(0),
            gone: set(8)?,
            ended: set(9)?,
            released: set(10)?,
            looked: set(12)?,
            back: r.get(13)?,
        })
    })
    .optional()
}

impl Tree {
    fn there(&self, tools: &Tools, project: &Project) -> Result<There, String> {
        let seen = (self.branch.as_deref(), self.head.as_deref());
        own::there(tools, project, &self.path, &self.run, seen)
    }
}

fn read(shared: &Shared, run: &str) -> Result<Option<Tree>, String> {
    shared
        .with_db(|db| tree(db, "run_id", run))
        .map_err(|e| e.to_string())
}

/// Whether `session` is the chat of a run that isn't over: something will
/// still wake its agent.
pub(crate) fn goes_on(shared: &Shared, session: SessionId) -> Result<bool, String> {
    let going: bool = shared
        .with_db(|db| crate::auto_continue::any_time(db, &session.to_string()))
        .map_err(|e| e.to_string())?;
    Ok(going && over::open(shared, session)?.is_some())
}

/// Whether `session` is the chat of a run and works in the worktree made for
/// it.
pub(crate) fn has_one(db: &Connection, session: SessionId) -> rusqlite::Result<bool> {
    let tree = tree(db, "session_id", &session.to_string())?;
    Ok(tree.is_some_and(|tree| tree.session.is_some()))
}

/// Whether `session` is the chat of a run whose worktree went from under
/// it: an agent still alive there has no folder to work in.
pub(crate) fn lost(db: &Connection, session: &str) -> rusqlite::Result<bool> {
    let tree = tree(db, "session_id", session)?.filter(|tree| tree.session.is_some());
    Ok(tree.is_some_and(|tree| tree.gone || !own::is_worktree(&tree.path)))
}

/// The repository of `project`, and its git with the project's accounts.
fn repository(shared: &Shared, project: &ProjectId) -> Result<(Project, Tools), String> {
    let found = project_of(shared, project)?.ok_or("its project is no longer in chasm")?;
    let profile = crate::profile::of_project(shared, project)?;
    Ok((found, tools_for(shared, &profile)?))
}

/// Whether the folder of `project` is gone, or chasm no longer knows it.
fn folder_gone(shared: &Shared, project: &ProjectId) -> rusqlite::Result<bool> {
    let root = super::root_of(shared, project)?;
    Ok(root.is_none_or(|root| !Path::new(&root).is_dir()))
}

/// Makes the worktree of `run`, on a branch named for its automation and
/// the day, and returns the directory its agent works in. An earlier start
/// that was cut off is cleared away first, and its path is not used again.
pub(super) fn make(
    shared: &Arc<Shared>,
    run: &AutomationRunId,
    used: &store::Definition,
    now: i64,
) -> Result<PathBuf, NotRun> {
    let failed = |e: rusqlite::Error| NotRun::Failed(e.to_string());
    let before = read(shared, &run.0).map_err(NotRun::Failed)?;
    unmake(shared, run);
    let (project, tools) = repository(shared, &used.project).map_err(NotRun::Failed)?;
    let slug: String = (chasm_worktree::config::slugify(&used.name).chars())
        .take(SLUG_MAX)
        .collect();
    let slug = match slug.trim_matches('-') {
        "" => "automation",
        slug => slug,
    };
    let day = super::prompt::local(now).format("%b-%-d").to_string();
    let wanted = format!("auto/{slug}/{}", day.to_lowercase());
    let plan = {
        let _choosing = lock(&shared.trees.choosing);
        let taken: HashSet<PathBuf> = shared
            .with_db(|db| {
                db.prepare("SELECT worktree FROM automation_runs WHERE worktree IS NOT NULL")?
                    .query_map([], |r| r.get::<_, String>(0).map(PathBuf::from))?
                    .collect::<rusqlite::Result<_>>()
            })
            .map_err(failed)?;
        let used = |path: &Path| {
            taken.contains(path) || before.as_ref().is_some_and(|before| before.path == path)
        };
        let plan = own::plan(&tools, &project, &wanted, used).map_err(NotRun::Failed)?;
        shared
            .db()
            .execute(
                "UPDATE automation_runs SET worktree = ?2, made_branch = ?3, branch = ?3, \
                 made_ms = ?4 WHERE run_id = ?1",
                params![run.0, plan.path.to_string_lossy(), plan.branch, now],
            )
            .map_err(failed)?;
        plan
    };
    crate::kill_point("automation-tree-planned");
    let (path, dir) = (plan.path.clone(), plan.working_dir().to_owned());
    let made = make_own(shared, &used.project, &run.0, WorktreeOpKind::Create, plan);
    if let Err(e) = made {
        unmake(shared, run);
        return Err(e);
    }
    marked(&path, &run.0);
    note(shared, &run.0);
    crate::kill_point("automation-tree-made");
    Ok(dir)
}

/// Marks the worktree at `path` as `run`'s. Without the mark it is told by
/// its branch.
fn marked(path: &Path, run: &str) {
    if let Err(e) = own::mark(path, run) {
        eprintln!("chasmd: automation run {run}: cannot mark its worktree: {e}");
    }
}

/// Clears away the worktree of `run`, which has no chat: nobody worked in
/// it.
pub(super) fn unmake(shared: &Shared, run: &AutomationRunId) {
    let cleared = (|| {
        let Some(tree) = read(shared, &run.0)? else {
            return Ok(());
        };
        forget_own(shared, &run.0).map_err(|e| e.to_string())?;
        // Whatever stays is in nobody's way: no run has its path again.
        if let Err(e) = repository(shared, &tree.project).and_then(|(project, tools)| {
            own::scrap(&tools, &project, &tree.path, &tree.made_branch, &run.0)?;
            crate::worktree::refresh(shared, &project.root);
            Ok(())
        }) {
            let path = tree.path.display();
            eprintln!("chasmd: automation run {}: cannot clear {path}: {e}", run.0);
        }
        shared
            .db()
            .execute(
                "UPDATE automation_runs SET worktree = NULL, made_branch = NULL, branch = NULL, \
                 head = NULL, made_ms = NULL WHERE run_id = ?1",
                [&run.0],
            )
            .map(drop)
            .map_err(|e| e.to_string())
    })();
    if let Err::<(), String>(e) = cleared {
        eprintln!("chasmd: automation run {}: {e}", run.0);
    }
}

/// Records where the worktree of `run` is now, if it can be told.
pub(super) fn note(shared: &Shared, run: &str) {
    let noted = (|| {
        let Some(tree) = read(shared, run)?.filter(|t| !t.gone) else {
            return Ok(());
        };
        let (project, tools) = repository(shared, &tree.project)?;
        if tree.there(&tools, &project)? != There::Own {
            return Ok(());
        }
        let (head, branch) = own::at(&tools, &tree.path)?;
        seen_at(shared, run, branch.as_deref(), Some(&head)).map_err(|e| e.to_string())
    })();
    if let Err::<(), String>(e) = noted {
        eprintln!("chasmd: automation run {run}: cannot tell where its worktree is: {e}");
    }
}

fn seen_at(
    shared: &Shared,
    run: &str,
    branch: Option<&str>,
    head: Option<&str>,
) -> rusqlite::Result<()> {
    shared
        .db()
        .execute(
            "UPDATE automation_runs SET branch = ?2, head = ?3 WHERE run_id = ?1",
            params![run, branch, head],
        )
        .map(drop)
}

/// Has the worktree of `run` looked at now.
pub(super) fn soon(shared: &Shared, run: &str) {
    ask(&mut lock(&shared.trees.next), run);
    shared.wake_schedule();
}

/// Has the worktree of the run whose chat is `session`, if it is one,
/// looked at now that its agent is done.
pub(super) fn agent_done(shared: &Shared, session: &str) {
    match shared.with_db(|db| tree(db, "session_id", session)) {
        Ok(Some(tree)) if tree.ended && !tree.gone => soon(shared, &tree.run),
        Ok(_) => {}
        Err(e) => eprintln!("chasmd: session {session}: cannot read its worktree: {e}"),
    }
}

/// Has the worktree at `path`, if it is a run's, looked at now that its
/// branch was merged.
pub(crate) fn merged(shared: &Shared, path: &Path) {
    match shared.with_db(|db| tree(db, "worktree", &path.to_string_lossy())) {
        Ok(Some(tree)) if tree.ended && !tree.gone => soon(shared, &tree.run),
        Ok(_) => {}
        Err(e) => eprintln!("chasmd: {}: cannot read its run: {e}", path.display()),
    }
}

/// [`merged`], where the worktree at `path` changed, or went, by other hands
/// than chasm's: an operation of chasm's that runs there tells what came of it
/// itself.
pub(crate) fn elsewhere(shared: &Shared, path: &Path) {
    let running =
        "SELECT EXISTS (SELECT 1 FROM worktree_ops WHERE path = ?1 AND state = 'running')";
    match shared.with_db(|db| op_there(db, running, path)) {
        Ok(true) => {}
        Ok(false) => merged(shared, path),
        Err(e) => eprintln!(
            "chasmd: {}: cannot read its operations: {e}",
            path.display()
        ),
    }
}

/// Whether the worktree at `path` is of a run that is over and holds up the
/// next one.
pub(crate) fn waits(db: &Connection, path: &str) -> rusqlite::Result<bool> {
    db.prepare_cached(
        "SELECT EXISTS (SELECT 1 FROM automation_runs WHERE worktree = ?1 \
         AND gone_ms IS NULL AND ended_ms IS NOT NULL AND released_ms IS NULL)",
    )?
    .query_row([path], |r| r.get(0))
}

/// What `sql` says of the operations on the worktree at `path`.
fn op_there(db: &Connection, sql: &str, path: &Path) -> rusqlite::Result<bool> {
    db.prepare_cached(sql)?
        .query_row([path.to_string_lossy()], |r| r.get(0))
}

/// Has the worktrees that were kept because they were in use looked at
/// again: someone went elsewhere, or an agent is done.
pub(crate) fn left(shared: &Shared) {
    let mut next = lock(&shared.trees.next);
    let before = next.len();
    next.retain(|_, next| match next {
        Next::At { in_use, .. } => !*in_use,
        Next::Looking { left, .. } => {
            *left = true;
            true
        }
    });
    if next.len() < before {
        drop(next);
        shared.wake_schedule();
    }
}

/// Looks, on a thread each, at the worktrees whose time it is at `now`.
pub(super) fn look(shared: &Arc<Shared>, now: i64) -> Result<(), String> {
    let runs: Vec<String> = shared
        .with_db(|db| {
            db.prepare_cached(
                "SELECT run_id FROM automation_runs WHERE worktree IS NOT NULL \
                 AND session_id IS NOT NULL AND (gone_ms IS NULL \
                   OR ended_ms IS NOT NULL AND released_ms IS NULL)",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()
        })
        .map_err(|e| e.to_string())?;
    for run in runs {
        let next = lock(&shared.trees.next).get(&run).copied();
        // One further off than it can be is from before the clock was set
        // back.
        let before = match next {
            Some(Next::At { at, .. }) if at > now && at <= now + LOOK_EVERY => continue,
            Some(Next::At {
                wait, in_use: true, ..
            }) => wait,
            _ => 0,
        };
        let Some(hold) = Hold::try_begin(shared, &run) else {
            continue;
        };
        let going = Next::Looking {
            again: false,
            left: false,
        };
        lock(&shared.trees.next).insert(run.clone(), going);
        let on = shared.clone();
        thread::spawn(move || {
            let began = now_ms();
            let next = tend(&on, &run).unwrap_or_else(|e| {
                eprintln!("chasmd: automation run {run}: cannot look at its worktree: {e}");
                Kept::Until(LOOK_EVERY)
            });
            let (wait, in_use) = match next {
                Kept::Until(wait) => (wait, false),
                Kept::InUse => ((before * 2).clamp(RETRY, LOOK_EVERY), true),
            };
            // What changed since it began, maybe through a sleep, it may
            // have missed.
            let at = began + wait;
            let mut all = lock(&on.trees.next);
            match all.get(&run) {
                Some(Next::Looking { again, left }) if *again || in_use && *left => {
                    all.remove(&run);
                }
                _ => drop(all.insert(run, Next::At { at, wait, in_use })),
            }
            drop(all);
            drop(hold);
            // A due time may have waited for this.
            on.wake_schedule();
        });
    }
    Ok(())
}

/// Whether what `run`, which is over, left was looked at since `due`, for
/// that due time to count as skipped. If not, that is done now, and the due
/// time waits for it, up to [`DUE_WAIT`].
pub(super) fn looked(shared: &Shared, run: &str, looked_ms: Option<i64>, due: i64) -> bool {
    let mut waiting = lock(&shared.trees.due);
    if looked_ms.is_none_or(|at| at < due) {
        match waiting.get(run) {
            Some((of, since)) if *of == due => {
                if since.elapsed() < DUE_WAIT {
                    return false;
                }
            }
            _ => {
                waiting.insert(run.to_owned(), (due, Instant::now()));
                ask(&mut lock(&shared.trees.next), run);
                return false;
            }
        }
    }
    waiting.remove(run);
    true
}

/// Looks at what the runs of `automation` left that holds up the next.
pub(super) fn look_first(shared: &Arc<Shared>, automation: &AutomationId) -> rusqlite::Result<()> {
    let waiting: Vec<String> = shared.with_db(|db| {
        db.prepare_cached(
            "SELECT run_id FROM automation_runs WHERE automation_id = ?1 \
             AND ended_ms IS NOT NULL AND released_ms IS NULL",
        )?
        .query_map([&automation.0], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()
    })?;
    for run in waiting {
        let _hold = Hold::begin(shared, &run);
        if let Err(e) = tend(shared, &run) {
            eprintln!("chasmd: automation run {run}: cannot look at its worktree: {e}");
        }
    }
    Ok(())
}

/// Until when a worktree is left alone.
enum Kept {
    Until(i64),
    InUse,
}

/// Looks at the worktree of `run`: notices that it is gone, tells what an
/// ended run left, lets the next run start if that is nothing, and removes
/// it then.
fn tend(shared: &Arc<Shared>, run: &str) -> Result<Kept, String> {
    let now = now_ms();
    let sql = |e: rusqlite::Error| e.to_string();
    let Some(tree) = read(shared, run)? else {
        return Ok(Kept::Until(LOOK_EVERY));
    };
    if tree.gone {
        release(shared, run, false)?;
        return Ok(Kept::Until(LOOK_EVERY));
    }
    // Its end takes in what came of it. What is there meanwhile is no news.
    if crate::removal::fenced(&shared.db(), &tree.path).map_err(sql)? {
        return Ok(Kept::InUse);
    }
    let found = repository(shared, &tree.project);
    let there = match &found {
        Ok((project, tools)) => tree.there(tools, project),
        // The project was closed in chasm, or can't be read.
        Err(e) => Err(e.clone()),
    };
    // Git can't tell without the project, but nothing is there.
    let there = match there {
        Err(_) if own::vacant(&tree.path) && folder_gone(shared, &tree.project).map_err(sql)? => {
            Ok(There::Nothing)
        }
        there => there,
    };
    if let Ok(There::Nothing | There::SomethingElse) = there {
        gone(shared, &tree)?;
        return Ok(Kept::Until(LOOK_EVERY));
    }
    if !tree.ended {
        return Ok(Kept::Until(THERE_EVERY));
    }
    stopped(shared, &tree).map_err(sql)?;
    let seen = there.and_then(|_| {
        let (project, tools) = found.as_ref().map_err(Clone::clone)?;
        // One the next run doesn't wait for is looked at once it can go.
        let now = match tree.released {
            true => Some(inspection(shared, &tree, tools, project)?),
            false => None,
        };
        if let Some(now) = &now
            && in_use(shared, &tree.path, now).is_err()
        {
            // What a reply did meanwhile is what comes back if it goes.
            if now.head.is_some() {
                let (branch, head) = (now.branch.as_deref(), now.head.as_deref());
                seen_at(shared, run, branch, head).map_err(|e| e.to_string())?;
            }
            return Ok(None);
        }
        let left = changes(shared, &tree, tools, project)?;
        // Asked before the look is recorded: from then on a due time that
        // passes counts as skipped.
        let merged = left.is_none() && !tree.released && was_merged(shared, &tree, tools, project)?;
        Ok(Some((left, merged)))
    });
    let (left, merged) = match seen {
        Ok(None) => return Ok(Kept::InUse),
        Ok(Some(seen)) => seen,
        Err(reason) => (Some(AutomationLeft::Unknown { reason }), false),
    };
    // What a reply leaves later is no news: the user is there.
    if !tree.released {
        (|| {
            let mut db = shared.db();
            let tx = db.transaction()?;
            tx.execute(
                // Changes stay told of once merged, and for a while git can't
                // tell.
                "UPDATE automation_runs SET looked_ms = ?2, changes = CASE \
                   WHEN json_extract(changes, '$.Changes') IS NOT NULL \
                     AND json_extract(?3, '$.Changes') IS NULL THEN changes ELSE ?3 END \
                 WHERE run_id = ?1",
                params![run, now, left.as_ref().map(store::json)],
            )?;
            if left.is_some() {
                notices::left_changes(&tx, &AutomationRunId(run.into()))?;
            }
            tx.commit()
        })()
        .map_err(sql)?;
        super::changed(shared);
    }
    if left.is_some() {
        return Ok(Kept::Until(LOOK_EVERY));
    }
    release(shared, run, merged)?;
    crate::kill_point("automation-released");
    let (project, tools) = found?;
    match remove(shared, &tree, &tools, &project) {
        Ok(()) => Ok(Kept::Until(LOOK_EVERY)),
        Err(NotRun::Busy(_)) => Ok(Kept::InUse),
        Err(NotRun::Failed(e)) => Err(e),
    }
}

/// Waits for the stop of the agent of `tree`'s run, asked for as it ended.
fn stopped(shared: &Shared, tree: &Tree) -> rusqlite::Result<()> {
    let Some(session) = tree.session else {
        return Ok(());
    };
    let until = Instant::now() + STOP_WAIT;
    while Instant::now() < until {
        let stopping: bool = shared.with_db(|db| {
            db.query_row(
                "SELECT EXISTS (SELECT 1 FROM stop_intents \
                 WHERE session_id = ?1 AND completed_ms IS NULL)",
                [session.to_string()],
                |r| r.get(0),
            )
        })?;
        if !stopping {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Lets the run after `run` start, if `run` is over. `merged` is whether
/// work of it was merged. Whoever merged or removed the changes it left knows
/// of the run, so that is no news any more, unless how it ended is still to
/// be told.
fn release(shared: &Shared, run: &str, merged: bool) -> Result<(), String> {
    let released = (|| {
        let mut db = shared.db();
        let tx = db.transaction()?;
        let now = now_ms();
        let left: Option<bool> = tx
            .query_row(
                "UPDATE automation_runs SET released_ms = ?2, merged = ?3 \
                 WHERE run_id = ?1 AND ended_ms IS NOT NULL AND released_ms IS NULL \
                 RETURNING json_extract(changes, '$.Changes') IS NOT NULL \
                   AND NOT EXISTS (SELECT 1 FROM automation_notices n \
                     WHERE n.run_id = automation_runs.run_id AND n.told_ms IS NULL \
                       AND n.kind IN ('finding', 'failed'))",
                params![run, now, merged],
                |r| r.get(0),
            )
            .optional()?;
        if left == Some(true) {
            store::see(&tx, &AutomationRunId(run.into()), now)?;
        }
        tx.commit()?;
        Ok(left.is_some())
    })()
    .map_err(|e: rusqlite::Error| e.to_string())?;
    if released {
        super::changed(shared);
        shared.wake_schedule();
    }
    Ok(())
}

/// Ends what would wake the agent of `session`, whose worktree is gone.
pub(crate) fn end_wakes(tx: &Connection, session: &str, now: i64) -> rusqlite::Result<()> {
    crate::schedule::end_all(tx, session, HeartbeatEnd::FolderGone {}, now)?;
    crate::watches::store::folder_gone(tx, session, now)?;
    crate::ci::stop(tx, session, None).map(drop)
}

/// Takes in that the worktree of `tree` is gone.
fn gone(shared: &Shared, tree: &Tree) -> Result<(), String> {
    (|| {
        let mut db = shared.db();
        let tx = db.transaction()?;
        tx.execute(
            "UPDATE automation_runs SET gone_ms = ?2, held = released_ms IS NULL \
             WHERE run_id = ?1",
            params![tree.run, now_ms()],
        )?;
        if let Some(session) = tree.session {
            end_wakes(&tx, &session.to_string(), now_ms())?;
        }
        tx.commit()
    })()
    .map_err(|e: rusqlite::Error| e.to_string())?;
    if let Some(session) = tree.session {
        shared.engine().control_changed(&session.to_string());
    }
    let merged = !tree.released && merged_before(shared, tree).unwrap_or(false);
    release(shared, &tree.run, merged)?;
    super::changed(shared);
    Ok(())
}

/// Whether work in the worktree of `tree`, where nothing is left to merge,
/// was merged, and not undone.
fn was_merged(
    shared: &Shared,
    tree: &Tree,
    tools: &Tools,
    project: &Project,
) -> Result<bool, String> {
    let made = own::made(tools, &tree.path)?;
    if made.is_empty() {
        return Ok(false);
    }
    let mains = own::mains(tools, project)?;
    for commit in &made {
        if mains.lack(tools, &project.root, &[commit])? == 0 {
            return Ok(true);
        }
    }
    // Merged as another commit, it is still checked out.
    let (head, branch) = own::at(tools, &tree.path)?;
    Ok(made.contains(&head)
        && branch.is_some_and(|b| merged_at(shared, &tree.project, &project.root, &b, &head)))
}

/// Whether the commits `tree`'s run left were merged, now that its worktree
/// is gone.
fn merged_before(shared: &Shared, tree: &Tree) -> Result<bool, String> {
    let (committed, branch, head): (bool, Option<String>, Option<String>) = shared
        .with_db(|db| {
            db.query_row(
                "SELECT coalesce(json_extract(changes, '$.Changes.commits'), 0) > 0, branch, head \
                 FROM automation_runs WHERE run_id = ?1",
                [&tree.run],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
        })
        .map_err(|e| e.to_string())?;
    let Some(head) = head.filter(|_| committed) else {
        return Ok(false);
    };
    let (project, tools) = repository(shared, &tree.project)?;
    let root = &project.root;
    Ok(
        own::mains(&tools, &project)?.lack(&tools, root, &[&head])? == 0
            || branch.is_some_and(|b| merged_at(shared, &tree.project, root, &b, &head)),
    )
}

/// Takes in that the worktree at `path`, as `last` has it, was removed by
/// chasm.
pub(crate) fn removed(shared: &Shared, path: &Path, last: &Token) {
    let taken = (|| {
        let found = shared
            .with_db(|db| tree(db, "worktree", &path.to_string_lossy()))
            .map_err(|e| e.to_string())?;
        let Some(tree) = found.filter(|t| !t.gone) else {
            return Ok(());
        };
        seen_at(
            shared,
            &tree.run,
            last.branch.as_deref(),
            last.head.as_deref(),
        )
        .map_err(|e| e.to_string())?;
        gone(shared, &tree)
    })();
    if let Err::<(), String>(e) = taken {
        let path = path.display();
        eprintln!("chasmd: cannot record that the run's worktree {path} is gone: {e}");
    }
}

/// What is in the worktree of `tree`, and in no main branch.
fn changes(
    shared: &Shared,
    tree: &Tree,
    tools: &Tools,
    project: &Project,
) -> Result<Option<AutomationLeft>, String> {
    let found = inspect::inspect(tools, project, &tree.path)?;
    let head = found.head.clone().ok_or("it has no commit")?;
    seen_at(shared, &tree.run, found.branch.as_deref(), Some(&head)).map_err(|e| e.to_string())?;
    let files = files(shared, tools, &found)?;
    // The commits its agent may have left work at, and their branches.
    let mut tips = BTreeMap::from([(head, BTreeSet::from_iter(found.branch.clone()))]);
    let made = own::tip(tools, &project.root, &tree.made_branch)?;
    let made = made.map(|tip| (tip, tree.made_branch.clone()));
    for (tip, branch) in made.into_iter().chain(own::worked_on(tools, &tree.path)?) {
        tips.entry(tip).or_default().insert(branch);
    }
    let all: Vec<&str> = tips.keys().map(String::as_str).collect();
    let root = &project.root;
    let mains = own::mains(tools, project)?;
    let mut commits = mains.lack(tools, root, &all)?;
    // Only then does it matter what the remote has.
    if files == 0 && commits > 0 {
        if let Some(of) = &mains.remote {
            let mut ctx = StepCtx {
                tools,
                timeout: FETCH.limit,
                stop: &AtomicBool::new(false),
                on_line: &mut |_| {},
                on_progress: &mut |_| {},
                on_spawn: &mut |_| {},
            };
            // Offline, what was fetched before still counts.
            let _ = fetch::refresh(&project.git_dir, root, of, FETCH, &mut ctx);
        }
        let mains = own::mains(tools, project)?;
        commits = mains.lack(tools, root, &all)?;
        let mut merged = commits > 0;
        for (tip, branches) in &tips {
            merged = merged
                && (mains.lack(tools, root, &[tip])? == 0
                    || (branches.iter()).any(|b| merged_at(shared, &tree.project, root, b, tip)));
        }
        if merged {
            commits = 0;
        }
    }
    Ok((files > 0 || commits > 0).then_some(AutomationLeft::Changes { files, commits }))
}

/// How many files of the worktree are changed, deleted or new, those chasm
/// set aside included.
fn files(shared: &Shared, tools: &Tools, found: &Inspection) -> Result<u32, String> {
    let aside = crate::worktree::files_set_aside(shared, tools, &found.path)?;
    let files: BTreeSet<&String> = [
        &found.changed,
        &found.untracked,
        &found.conflicted,
        &found.submodules,
        &found.nested,
        &aside,
    ]
    .into_iter()
    .flatten()
    .collect();
    Ok(u32::try_from(files.len()).unwrap_or(u32::MAX))
}

/// Whether the pull request of `branch`, asked for now, was merged with
/// `tip`, squashed or not.
fn merged_at(shared: &Shared, project: &ProjectId, root: &Path, branch: &str, tip: &str) -> bool {
    let asked = (|| {
        let config = shared.settings.config();
        let (_, tools) = pr::tools_of(&shared.db(), &config, &Tools::inherit(), project)?;
        let refs = github::Refs::read(&tools, shared.settings.hosts(), root, pr::REFS_TIMEOUT)
            .map_err(|e| e.to_string())?;
        let Some(target) = refs.target(branch) else {
            return Ok(false);
        };
        let answers = github::pull_requests(
            &tools,
            &pr::gh_bin(),
            &mut github::SummaryHosts::default(),
            &[target.lookup],
            pr::GH_TIMEOUT,
        )
        .map_err(|e| format!("{e:?}"))?;
        let Some(pull) = answers.into_iter().flatten().flatten().next() else {
            return Ok(false);
        };
        let by = Instant::now() + pr::REFS_TIMEOUT;
        Ok(pull.state == github::PrState::Merged
            && matches!(
                merge::pr_head(&tools, root, tip, &pull.head_sha, by),
                Some(merge::PrHead::At | merge::PrHead::Below)
            ))
    })();
    asked.unwrap_or_else(|e: String| {
        eprintln!("chasmd: cannot tell if the pull request of {branch} was merged: {e}");
        false
    })
}

fn inspection(
    shared: &Shared,
    tree: &Tree,
    tools: &Tools,
    project: &Project,
) -> Result<WorktreeInspection, String> {
    let found = inspect::inspect(tools, project, &tree.path)?;
    crate::removal::inspection(shared, &tree.project, found, None, None)
}

/// Whether `agent` is a side chat of `run`'s chat in which nothing goes on
/// and nothing typed waits to be sent.
fn rests(shared: &Shared, agent: &WorktreeAgent, run: Option<SessionId>) -> Result<bool, String> {
    let id = agent.session.to_string();
    let (of_run, unsent) = shared
        .with_db(|db| {
            let of = crate::role::read(db, &id)?;
            let of_run = run.is_some_and(|run| of == Some(SessionRole::SideChat { of: run }));
            Ok((of_run, crate::command::unsent(db, &id)?))
        })
        .map_err(|e: rusqlite::Error| e.to_string())?;
    Ok(of_run
        && !unsent
        && agent.queued == 0
        && agent.tasks.is_empty()
        && over::open(shared, agent.session)?.is_none())
}

/// Why the run's worktree at `path`, inspected as `now`, can't go yet
/// although nothing in it would be lost, if it can't: someone works in it, or
/// looks at it. Its chat in view keeps only one that a reply brought back, or
/// each message there would make it anew.
pub(crate) fn in_use(shared: &Shared, path: &Path, now: &WorktreeInspection) -> Result<(), String> {
    let found = shared
        .with_db(|db| tree(db, "worktree", &path.to_string_lossy()))
        .map_err(|e| e.to_string())?;
    let back = found.as_ref().is_some_and(|tree| tree.back);
    let session = found.and_then(|tree| tree.session);
    for agent in &now.agents {
        if Some(agent.session) != session && !rests(shared, agent, session)? {
            return Err("another agent is in it".into());
        }
    }
    if !now.terminals.is_empty() {
        return Err("a terminal is open in it".into());
    }
    if let Some(session) = session
        && now.agents.iter().any(|a| a.session == session)
        && let Some(why) = over::open(shared, session)?
    {
        return Err(why.into());
    }
    match crate::merge_removal::shown(shared, &now.path, now, session.filter(|_| !back)) {
        Some(why) => Err(why),
        None => Ok(()),
    }
}

/// Removes the worktree of `tree`, in which nothing would be lost, with the
/// branch made for it.
fn remove(
    shared: &Arc<Shared>,
    tree: &Tree,
    tools: &Tools,
    project: &Project,
) -> Result<(), NotRun> {
    let any = "SELECT EXISTS (SELECT 1 FROM worktree_ops WHERE path = ?1)";
    let op_there = shared.with_db(|db| op_there(db, any, &tree.path));
    if op_there.map_err(|e| NotRun::Failed(e.to_string()))? {
        return Err(NotRun::Busy("an operation there isn't over".into()));
    }
    let now = inspection(shared, tree, tools, project).map_err(NotRun::Failed)?;
    in_use(shared, &tree.path, &now).map_err(NotRun::Busy)?;
    // What came since it was looked at for changes.
    let head = read(shared, &tree.run)
        .map_err(NotRun::Failed)?
        .and_then(|tree| tree.head);
    let files = [
        &now.changed,
        &now.untracked,
        &now.conflicted,
        &now.submodules,
        &now.nested,
        &now.set_aside,
    ];
    let token = (now.token)
        .filter(|_| now.head == head && files.iter().all(|files| files.is_empty()))
        .ok_or_else(|| NotRun::Busy("it has changes".into()))?;
    let on_made = now.branch.as_ref() == Some(&tree.made_branch);
    let worktree = WorktreeRef {
        project: tree.project.clone(),
        path: now.path,
    };
    remove_own(shared, worktree, token, on_made)?;
    // Its agent went on on another branch.
    if !on_made && let Err(e) = own::drop_branch(tools, project, &tree.made_branch) {
        eprintln!("chasmd: automation run {}: {e}", tree.run);
    }
    Ok(())
}

/// What came of [`ensure`].
pub(crate) enum Back {
    There,
    /// It is being removed: its end has the prompt looked at again.
    Going,
}

/// Has the worktree of the run whose chat is `session` there before its
/// agent starts in it: one that is gone comes back as it was, at its path.
/// An error says why it can't.
pub(crate) fn ensure(shared: &Arc<Shared>, session: &str) -> Result<Back, String> {
    let sql = |e: rusqlite::Error| e.to_string();
    let of_session = |db: &Connection| tree(db, "session_id", session);
    let read = || -> Result<Option<Tree>, String> {
        let tree = shared.with_db(of_session).map_err(sql)?;
        Ok(tree.filter(|tree| tree.session.is_some()))
    };
    let Some(tree) = read()? else {
        return Ok(Back::There);
    };
    let _hold = Hold::begin(shared, &tree.run);
    let Some(tree) = read()? else {
        return Ok(Back::There);
    };
    if crate::removal::fenced(&shared.db(), &tree.path).map_err(sql)? {
        return Ok(Back::Going);
    }
    let back = match crate::worktree::finish_own(shared, &tree.run) {
        None => {
            let (project, tools) = repository(shared, &tree.project)?;
            if tree.there(&tools, &project)? != There::Own {
                // Whoever removed it let the next run start.
                if !tree.gone {
                    gone(shared, &tree)?;
                }
                bring_back(shared, &tree, &tools, &project)
            } else if !tree.gone {
                // What its agent does from now on isn't what the run left.
                if tree.ended
                    && !tree.released
                    && !tree.looked
                    && let Err(e) = tend(shared, &tree.run)
                {
                    let run = &tree.run;
                    eprintln!("chasmd: automation run {run}: cannot look at its worktree: {e}");
                }
                return Ok(Back::There);
            } else {
                Ok(())
            }
        }
        Some(finished) => finished,
    };
    match back {
        Ok(()) => {}
        Err(NotRun::Busy(why)) => {
            eprintln!("chasmd: session {session}: its worktree can't come back yet: {why}");
            // It is asked for again at once.
            thread::sleep(Duration::from_millis(200));
            return Ok(Back::Going);
        }
        Err(NotRun::Failed(why)) => {
            return Err(format!(
                "the worktree of this run is gone and can't come back: {why}"
            ));
        }
    }
    returned(shared, &tree, false).map_err(sql)?;
    Ok(Back::There)
}

/// The worktree of `tree`, which was gone, is there again. If the user
/// `restored` it, what is in it holds up the next run if it did before; what a
/// reply brought back doesn't.
fn returned(shared: &Shared, tree: &Tree, restored: bool) -> rusqlite::Result<()> {
    marked(&tree.path, &tree.run);
    shared.db().execute(
        "UPDATE automation_runs SET gone_ms = NULL, made_ms = ?2, \
         released_ms = CASE WHEN ?3 AND held THEN NULL ELSE released_ms END WHERE run_id = ?1",
        params![tree.run, now_ms(), restored],
    )?;
    super::changed(shared);
    soon(shared, &tree.run);
    Ok(())
}

/// Takes in that the user restored a worktree at `path`: it is the run's
/// again, if one's was there.
pub(crate) fn restored(shared: &Shared, path: &Path) {
    let found = shared.with_db(|db| tree(db, "worktree", &path.to_string_lossy()));
    let taken = found.and_then(|found| match found.filter(|tree| tree.gone) {
        Some(tree) => returned(shared, &tree, true),
        None => Ok(()),
    });
    if let Err(e) = taken {
        let path = path.display();
        eprintln!("chasmd: cannot record that the run's worktree {path} is back: {e}");
    }
}

fn bring_back(
    shared: &Arc<Shared>,
    tree: &Tree,
    tools: &Tools,
    project: &Project,
) -> Result<(), NotRun> {
    // The newest is first. One from before it was last made or brought back
    // has an earlier state.
    let snapshots = snapshot::list(tools, &project.root).map_err(NotRun::Failed)?;
    let last = (snapshots.iter()).find(|s| s.path == tree.path && s.removed_ms >= tree.made_ms);
    let plan = own::plan_return(
        tools,
        project,
        &own::Gone {
            path: &tree.path,
            made: &tree.made_branch,
            branch: match last {
                Some(last) => last.branch.as_deref(),
                None => tree.branch.as_deref(),
            },
            head: tree.head.as_deref(),
            snapshot: last,
        },
    )
    .map_err(NotRun::Failed)?;
    crate::kill_point("automation-tree-returning");
    let kind = WorktreeOpKind::Restore;
    make_own(shared, &tree.project, &tree.run, kind, plan)
}

/// A plan to restore `snapshot` as the worktree of the run it is of, on the
/// branch that was kept when that was removed; `None` for any other.
pub(crate) fn restore_plan(
    shared: &Shared,
    tools: &Tools,
    project: &Project,
    snapshot: &Snapshot,
) -> Result<Option<CreatePlan>, String> {
    let path = snapshot.path.to_string_lossy();
    let found = shared.with_db(|db| tree(db, "worktree", &path));
    let Some(tree) = found.map_err(|e| e.to_string())?.filter(|tree| tree.gone) else {
        return Ok(None);
    };
    let gone = own::Gone {
        path: &tree.path,
        made: &tree.made_branch,
        branch: snapshot.branch.as_deref(),
        head: snapshot.head.as_deref(),
        snapshot: Some(snapshot),
    };
    // What the snapshot has doesn't fit a branch that moved since.
    Ok(own::plan_return(tools, project, &gone)
        .ok()
        .filter(|plan| matches!(plan.source, Source::Snapshot { kept: true, .. })))
}

/// Finishes bringing back the worktrees that a restart cut off, whether or
/// not a message still waits for it.
pub(crate) fn recover(shared: &Arc<Shared>) {
    let left = shared.with_db(|db| {
        let runs = crate::worktree::unfinished_own(db)?;
        (runs.iter())
            .map(|run| Ok(tree(db, "run_id", run)?.and_then(|tree| tree.session)))
            .collect::<rusqlite::Result<Vec<_>>>()
    });
    let left = left.unwrap_or_else(|e| {
        eprintln!("chasmd: cannot list the runs' worktrees to bring back: {e}");
        Vec::new()
    });
    for session in left.into_iter().flatten() {
        let session = session.to_string();
        // A message that waits does it itself.
        let Some(permit) = crate::resume::Permit::try_begin(shared, &session) else {
            continue;
        };
        let on = shared.clone();
        thread::spawn(move || {
            if let Err(e) = ensure(&on, &session) {
                eprintln!("chasmd: session {session}: {e}");
            }
            drop(permit);
            on.poke(&session);
        });
    }
}

/// Clears away the worktree of `run`, whose chat was deleted, unless
/// something in it would be lost; an error if someone is there.
pub(super) fn discard(shared: &Arc<Shared>, run: &str) -> Result<(), String> {
    let Some(tree) = read(shared, run)?.filter(|t| !t.gone) else {
        return Ok(());
    };
    let mut busy = None;
    let kept = (|| {
        let (project, tools) = repository(shared, &tree.project)?;
        if tree.there(&tools, &project)? != There::Own {
            return Ok(None);
        }
        if let Some(left) = changes(shared, &tree, &tools, &project)? {
            return Ok(Some(format!("{left:?}")));
        }
        match remove(shared, &tree, &tools, &project) {
            Ok(()) => Ok(None),
            Err(NotRun::Busy(why)) => {
                busy = Some(why);
                Ok(None)
            }
            Err(NotRun::Failed(why)) => Err(why),
        }
    })();
    if let Some(why) = busy {
        return Err(format!("{} is in use: {why}", tree.path.display()));
    }
    if let Some(why) = kept.unwrap_or_else(|e: String| Some(e)) {
        let path = tree.path.display();
        eprintln!("chasmd: automation run {run}: its worktree {path} stays: {why}");
    }
    Ok(())
}
